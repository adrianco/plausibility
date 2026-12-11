//! MCP proxy in front of an agent's tools (ADR 13).
//!
//! JSON-RPC 2.0, one message per line on stdio, as `mcp-gate`'s own server
//! (`crates/mcp-gate/src/server.rs`). The agent talks to the proxy as if it
//! were its tool server; the proxy starts the real tool server as a child
//! process. Every `tools/call` is mapped to a contract action by a tool map
//! and judged by the control filter: allowed calls are forwarded and the
//! verdict is attached to the result's `_meta`; held and denied calls never
//! reach the tool server and return an error result carrying the verdict
//! and the gate's receipt. Everything else passes through unchanged.

use crate::filter::{Call, ControlFilter};
use crate::gate::{Evidence, Gate};
use crate::signals::Point;
use plausibility_corpus::{ControlDecision, ControlVerdict};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// Key of the verdict in a result's `_meta`.
pub const META_KEY: &str = "plausibility/control";

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ActionRule {
    Fixed(String),
    FromArg {
        arg: String,
        map: BTreeMap<String, String>,
    },
}

/// How one tool's calls become contract actions.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRule {
    /// A read-only tool passes without a verdict.
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub action: Option<ActionRule>,
    /// Target template; `{arg}` is replaced by the argument's value.
    #[serde(default)]
    pub target: Option<String>,
    /// Arguments carrying the amount, trigger time (ns), plan version,
    /// controller version and deployed version.
    #[serde(default)]
    pub amount: Option<String>,
    #[serde(default)]
    pub trigger_at: Option<String>,
    #[serde(default)]
    pub plan_version: Option<String>,
    #[serde(default)]
    pub controller_version: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolMap {
    pub controller: String,
    pub tools: BTreeMap<String, ToolRule>,
}

fn arg_str(args: &Value, k: &str) -> Option<String> {
    args.get(k).and_then(|v| match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn fill_args(template: &str, args: &Value) -> String {
    let mut out = template.to_string();
    if let Some(obj) = args.as_object() {
        for (k, v) in obj {
            let s = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out = out.replace(&format!("{{{k}}}"), &s);
        }
    }
    out
}

impl ToolMap {
    /// The contract call for a tool call; `Ok(None)` for a read-only tool.
    /// An unknown tool maps to an action named after the tool, which the
    /// contract will not contain (denied as unsafe).
    pub fn call(&self, tool: &str, args: &Value, now: i64) -> Option<Call> {
        let Some(rule) = self.tools.get(tool) else {
            return Some(Call {
                at_ns: now,
                controller: self.controller.clone(),
                action: tool.to_string(),
                target: "unknown".into(),
                ..Call::default()
            });
        };
        if rule.read_only {
            return None;
        }
        let action = match &rule.action {
            Some(ActionRule::Fixed(a)) => a.clone(),
            Some(ActionRule::FromArg { arg, map }) => arg_str(args, arg)
                .and_then(|v| map.get(&v).cloned())
                .unwrap_or_else(|| format!("{tool}:unmapped")),
            None => tool.to_string(),
        };
        let num = |k: &Option<String>| k.as_ref().and_then(|k| args.get(k)).and_then(Value::as_f64);
        let st = |k: &Option<String>| k.as_ref().and_then(|k| arg_str(args, k));
        Some(Call {
            at_ns: now,
            controller: self.controller.clone(),
            action,
            target: rule
                .target
                .as_deref()
                .map_or_else(|| "unknown".into(), |t| fill_args(t, args)),
            amount: num(&rule.amount).map(f64::abs),
            trigger_at_ns: num(&rule.trigger_at).map(|x| x as i64),
            controller_version: st(&rule.controller_version),
            plan_version: st(&rule.plan_version),
            version: st(&rule.version),
        })
    }
}

/// A line of the proxy's `--signals` feed.
#[derive(Clone, Debug, Deserialize)]
pub struct SignalLine {
    pub name: String,
    pub zone: String,
    pub at_ns: i64,
    #[serde(default)]
    pub value: Option<f64>,
    pub confidence: u8,
    #[serde(default)]
    pub counter: bool,
}

pub fn load_signals<G: Gate, E: Evidence>(
    f: &mut ControlFilter<G, E>,
    text: &str,
) -> Result<usize, String> {
    let mut n = 0;
    for (i, l) in text.lines().enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        let s: SignalLine =
            serde_json::from_str(l).map_err(|e| format!("signals line {}: {e}", i + 1))?;
        f.signals.push_named(
            &s.name,
            &s.zone,
            s.counter,
            Point {
                at_ns: s.at_ns,
                value: s.value.unwrap_or(f64::NAN),
                confidence: s.confidence,
            },
        );
        n += 1;
    }
    Ok(n)
}

pub fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

fn write_line(out: &Mutex<Box<dyn Write + Send>>, v: &Value) {
    let mut o = out.lock().unwrap();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

/// The proxy over arbitrary streams (stdio in `run_stdio`, pipes in tests).
pub struct Proxy<G: Gate, E: Evidence> {
    pub filter: ControlFilter<G, E>,
    pub map: ToolMap,
    /// Every verdict, in order (written to `--log` by the binary).
    pub verdicts: Vec<ControlVerdict>,
    /// Clock for calls (wall clock by default).
    pub clock: Box<dyn FnMut() -> i64 + Send>,
}

impl<G: Gate, E: Evidence> Proxy<G, E> {
    pub fn new(filter: ControlFilter<G, E>, map: ToolMap) -> Self {
        Proxy {
            filter,
            map,
            verdicts: Vec::new(),
            clock: Box::new(now_ns),
        }
    }

    /// Serve: read client messages from `client_in`, write replies to
    /// `client_out`, and talk to the tool server started by `upstream`.
    pub fn serve(
        &mut self,
        client_in: impl BufRead,
        client_out: Box<dyn Write + Send>,
        upstream: &mut Command,
    ) -> Result<(), String> {
        let mut child: Child = upstream
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("starting tool server: {e}"))?;
        let mut up_in: ChildStdin = child.stdin.take().ok_or("no stdin")?;
        let up_out = child.stdout.take().ok_or("no stdout")?;
        let out: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(client_out));
        // Responses to forwarded tools/call requests come back to us; all
        // other upstream messages go straight to the client.
        let waiting: Arc<Mutex<HashMap<String, Sender<Value>>>> = Arc::default();
        let reader = {
            let out = out.clone();
            let waiting = waiting.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(up_out).lines() {
                    let Ok(line) = line else { break };
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let key = msg.get("id").map(Value::to_string);
                    let tx = key.and_then(|k| waiting.lock().unwrap().remove(&k));
                    match tx {
                        Some(tx) => {
                            let _ = tx.send(msg);
                        }
                        None => write_line(&out, &msg),
                    }
                }
            })
        };
        for line in client_in.lines() {
            let line = line.map_err(|e| e.to_string())?;
            if line.trim().is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(&line) {
                Ok(m) => m,
                Err(e) => {
                    write_line(
                        &out,
                        &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("Parse error: {e}")}}),
                    );
                    continue;
                }
            };
            let is_call = msg.get("method").and_then(Value::as_str) == Some("tools/call")
                && msg.get("id").is_some();
            if !is_call {
                writeln!(up_in, "{msg}").map_err(|e| e.to_string())?;
                up_in.flush().map_err(|e| e.to_string())?;
                continue;
            }
            let id = msg["id"].clone();
            let tool = msg["params"]["name"].as_str().unwrap_or("").to_string();
            let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
            let now = (self.clock)();
            let verdict = self.map.call(&tool, &args, now).map(|call| {
                // Only an allowed call runs; record it as executed only then.
                let v = self.filter.evaluate(&call, false);
                if v.decision == ControlDecision::Allow {
                    // Re-evaluate as executed would double-count evidence and
                    // receipts, so record the execution directly.
                    self.filter.record_executed(&call);
                }
                self.verdicts.extend(self.filter.advance(now));
                v
            });
            match &verdict {
                Some(v) if v.decision != ControlDecision::Allow => {
                    self.verdicts.push(v.clone());
                    let text = format!(
                        "plausibility control filter: {} {} on {} {}: {}",
                        serde_json::to_value(v.decision)
                            .unwrap()
                            .as_str()
                            .unwrap_or(""),
                        v.action,
                        v.target,
                        if v.hazards.is_empty() {
                            String::new()
                        } else {
                            format!("({})", v.hazards.join(", "))
                        },
                        v.reasons.join("; ")
                    );
                    write_line(
                        &out,
                        &json!({"jsonrpc": "2.0", "id": id, "result": {
                            "content": [{"type": "text", "text": text}],
                            "isError": true,
                            "_meta": {META_KEY: v}
                        }}),
                    );
                }
                _ => {
                    if let Some(v) = &verdict {
                        self.verdicts.push(v.clone());
                    }
                    let (tx, rx): (Sender<Value>, Receiver<Value>) = channel();
                    waiting.lock().unwrap().insert(id.to_string(), tx);
                    writeln!(up_in, "{msg}").map_err(|e| e.to_string())?;
                    up_in.flush().map_err(|e| e.to_string())?;
                    let mut resp = rx.recv().map_err(|_| "tool server closed".to_string())?;
                    if let (Some(v), Some(r)) = (
                        &verdict,
                        resp.get_mut("result").and_then(Value::as_object_mut),
                    ) {
                        let meta = r.entry("_meta").or_insert(json!({}));
                        if let Some(m) = meta.as_object_mut() {
                            m.insert(META_KEY.into(), serde_json::to_value(v).unwrap());
                        }
                    }
                    write_line(&out, &resp);
                }
            }
        }
        drop(up_in);
        let _ = child.wait();
        let _ = reader.join();
        Ok(())
    }
}

/// A stub MCP tool server for tests and demos: `scale_service`,
/// `shift_traffic`, `restart_service` (mutating) and `get_status` (read
/// only, reports how many mutating calls it has executed).
pub fn stub_tools(input: impl BufRead, mut out: impl Write) {
    let mut executed: Vec<String> = Vec::new();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id").cloned() else {
            continue; // notification
        };
        let result = match msg["method"].as_str().unwrap_or("") {
            "initialize" => {
                json!({"protocolVersion": "2024-11-05", "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "stub-tools", "version": "0.1.0"}})
            }
            "tools/list" => json!({"tools": [
                {"name": "scale_service", "description": "Scale a service in a zone", "inputSchema": {"type": "object",
                    "properties": {"service": {"type": "string"}, "zone": {"type": "string"}, "direction": {"enum": ["out", "in"]}, "replicas": {"type": "integer"}},
                    "required": ["service", "zone", "direction", "replicas"]}},
                {"name": "shift_traffic", "description": "Move traffic away from a zone", "inputSchema": {"type": "object",
                    "properties": {"zone": {"type": "string"}, "alert_fired_at_ns": {"type": "integer"}}, "required": ["zone"]}},
                {"name": "restart_service", "description": "Restart a service in a zone", "inputSchema": {"type": "object",
                    "properties": {"service": {"type": "string"}, "zone": {"type": "string"}}, "required": ["service", "zone"]}},
                {"name": "get_status", "description": "Mutating calls executed so far", "inputSchema": {"type": "object"}}
            ]}),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                if name == "get_status" {
                    json!({"content": [{"type": "text", "text": serde_json::to_string(&executed).unwrap()}]})
                } else {
                    executed.push(format!("{name} {}", msg["params"]["arguments"]));
                    json!({"content": [{"type": "text", "text": format!("ok: {name}")}]})
                }
            }
            m => {
                let _ = writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("Method not found: {m}")}})
                );
                let _ = out.flush();
                continue;
            }
        };
        let _ = writeln!(
            out,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "result": result})
        );
        let _ = out.flush();
    }
}
