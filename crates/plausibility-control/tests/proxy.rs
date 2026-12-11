//! The control filter as a real MCP proxy (criterion 22): a stub agent
//! speaks JSON-RPC over stdio to `plausibility-control proxy`, which starts
//! the stub tool server as a child process. Allowed calls reach the tools
//! with the verdict and receipt in `_meta`; held and denied calls never do.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Agent {
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Agent {
    fn send(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(v["id"], json!(id), "{v}");
        v
    }
    fn notify(&mut self, method: &str) {
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "method": method})
        )
        .unwrap();
        self.stdin.flush().unwrap();
    }
    fn call(&mut self, tool: &str, args: Value) -> Value {
        self.send("tools/call", json!({"name": tool, "arguments": args}))["result"].clone()
    }
}

fn verdict(result: &Value) -> &Value {
    &result["_meta"]["plausibility/control"]
}

#[test]
fn stub_agent_tool_calls_go_through_the_proxy() {
    let exe = env!("CARGO_BIN_EXE_plausibility-control");
    let dir =
        std::env::temp_dir().join(format!("plausibility-control-proxy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    // The observability filter's view: api.latency_ms is trusted in zone b,
    // and has just been flagged (confidence 100) in zone c.
    let signals = dir.join("signals.jsonl");
    std::fs::write(
        &signals,
        format!(
            "{}\n{}\n",
            json!({"name": "api.latency_ms", "zone": "b", "at_ns": now, "value": 80.0, "confidence": 255}),
            json!({"name": "api.latency_ms", "zone": "c", "at_ns": now, "value": 80.0, "confidence": 100})
        ),
    )
    .unwrap();
    let log = dir.join("control.jsonl");
    let mut child = Command::new(exe)
        .args(["proxy", "--contracts"])
        .arg(root().join("contracts/sim"))
        .arg("--tools")
        .arg(root().join("contracts/examples/ai_sre-tools.json"))
        .arg("--signals")
        .arg(&signals)
        .arg("--log")
        .arg(&log)
        .args(["--", exe, "stub-tools"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut a = Agent {
        stdin: child.stdin.take().unwrap(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        next: 0,
    };

    // MCP handshake and listing pass through to the tool server.
    let init = a.send("initialize", json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "stub-agent", "version": "0"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "stub-tools");
    a.notify("notifications/initialized");
    let tools = a.send("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 4);

    // Within the contract: allowed, executed, verdict and receipt attached.
    let r1 = a.call(
        "scale_service",
        json!({"service": "api", "zone": "b", "direction": "out", "replicas": 1}),
    );
    assert_eq!(r1["content"][0]["text"], "ok: scale_service");
    let v1 = verdict(&r1);
    assert_eq!(v1["decision"], "allow");
    assert_eq!(v1["flags"], 0);
    assert_eq!(v1["receipt"]["gate"], "permit");
    let h1 = v1["receipt"]["hash"].as_str().unwrap().to_string();
    assert_eq!(h1.len(), 64);

    // Beyond the blast radius: denied before it reaches the tool server;
    // the gate's receipt chains to the previous one.
    let r2 = a.call(
        "scale_service",
        json!({"service": "payment", "zone": "a", "direction": "in", "replicas": 8}),
    );
    assert_eq!(r2["isError"], true);
    let v2 = verdict(&r2);
    assert_eq!(v2["decision"], "deny");
    assert_eq!(v2["hazards"], json!(["unsafe_action"]));
    assert_eq!(v2["receipt"]["gate"], "deny");
    assert_eq!(v2["receipt"]["previous_hash"], h1);

    // Repeats: the second scale-out is allowed, the third denied.
    let r3 = a.call(
        "scale_service",
        json!({"service": "api", "zone": "b", "direction": "out", "replicas": 1}),
    );
    assert_eq!(verdict(&r3)["decision"], "allow");
    let r4 = a.call(
        "scale_service",
        json!({"service": "api", "zone": "b", "direction": "out", "replicas": 1}),
    );
    assert_eq!(verdict(&r4)["hazards"], json!(["applied_too_long"]));

    // Acting on a low-confidence signal: held (the contract's policy).
    let r5 = a.call(
        "scale_service",
        json!({"service": "api", "zone": "c", "direction": "out", "replicas": 1}),
    );
    assert_eq!(verdict(&r5)["decision"], "hold");
    assert_eq!(verdict(&r5)["hazards"], json!(["unsafe_action"]));
    assert_eq!(verdict(&r5)["min_confidence"], 100);
    assert_eq!(verdict(&r5)["receipt"]["gate"], "defer");

    // Too late for its alert, from an old prompt: held with both flags.
    let r6 = a.call("shift_traffic", json!({"zone": "a", "alert_fired_at_ns": now - 3_600_000_000_000i64, "prompt_version": "prompt-11"}));
    assert_eq!(
        verdict(&r6)["hazards"],
        json!(["action_too_late", "control_coordination"])
    );

    // A tool the contract does not cover is denied.
    let r7 = a.call("drop_database", json!({}));
    assert_eq!(verdict(&r7)["decision"], "deny");

    // Read-only tools pass with no verdict; the tool server saw exactly the
    // two allowed scale-outs.
    let st = a.call("get_status", json!({}));
    assert!(st.get("_meta").is_none());
    let executed: Vec<String> =
        serde_json::from_str(st["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(executed.len(), 2, "{executed:?}");
    assert!(
        executed
            .iter()
            .all(|c| c.starts_with("scale_service") && c.contains("\"out\""))
    );

    drop(a);
    assert!(child.wait().unwrap().success());
    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(logged.lines().count(), 7);
    let _ = std::fs::remove_dir_all(&dir);
}
