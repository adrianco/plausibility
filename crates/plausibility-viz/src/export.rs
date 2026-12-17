//! Self-contained HTML export: the static app (CSS and JS inlined) plus a
//! recorded run as the full list of server messages, gzip-compressed and
//! base64-encoded. The browser decompresses it with `DecompressionStream`
//! and replays it through the same event interface as the WebSocket.

use crate::engine::Engine;
use crate::protocol::{Batch, Hello, InTuple, ServerMsg};
use crate::run::Run;
use flate2::Compression;
use flate2::write::GzEncoder;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// Simulated time per embedded batch.
pub const BATCH_NS: i64 = 1_000_000_000;
/// Health snapshot period in the embedded stream.
pub const HEALTH_NS: i64 = 5_000_000_000;

/// All messages of a run, as the browser would receive them at any speed.
pub fn messages(run: Arc<Run>, mode: &str) -> Vec<ServerMsg> {
    let mut e = Engine::new(run.clone());
    let d = &run.data;
    let mut msgs = vec![
        ServerMsg::Hello(Hello {
            protocol: crate::protocol::PROTOCOL_VERSION,
            mode: mode.into(),
            scenario: d.scenario.clone(),
            seed: d.seed,
            start_ns: e.start_ns(),
            duration_ns: d.duration_ns,
            speed: 30.0,
            computed: run.computed(),
            source: d.source.clone(),
            description: d.description.clone(),
            layers: run.layers,
            notes: d.notes.clone(),
            source_url: d.source_url.clone(),
        }),
        ServerMsg::Meta(run.meta.clone()),
    ];
    let mut t = e.start_ns();
    let mut next_health = t;
    loop {
        let mut b = Batch::default();
        e.advance(t, &mut b);
        if !b.is_empty() {
            msgs.push(ServerMsg::Batch(b));
        }
        if t >= next_health {
            msgs.push(ServerMsg::Health(e.health(0.0)));
            next_health += HEALTH_NS;
        }
        if e.is_done() {
            break;
        }
        // Past the declared duration, jump to the end (final flush).
        t = if t >= d.duration_ns {
            i64::MAX
        } else {
            t + BATCH_NS
        };
    }
    msgs.push(ServerMsg::Health(e.health(0.0)));
    msgs.push(ServerMsg::End {
        t: e.clock().min(d.duration_ns.max(0)),
    });
    msgs
}

/// Keep every `stride`-th raw input sample per series (records, truth and
/// health are never dropped, so the scoreboard stays exact).
pub fn downsample(msgs: &mut [ServerMsg], stride: u32) {
    if stride <= 1 {
        return;
    }
    let mut seen: HashMap<u32, u32> = HashMap::new();
    for m in msgs.iter_mut() {
        if let ServerMsg::Batch(b) = m {
            b.s.retain(|InTuple(i, ..)| {
                let c = seen.entry(*i).or_insert(0);
                *c += 1;
                (*c - 1).is_multiple_of(stride)
            });
        }
    }
}

pub fn gzip_json(msgs: &[ServerMsg]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::new(9));
    serde_json::to_writer(&mut gz, msgs).expect("messages serialise");
    gz.finish().expect("in-memory gzip")
}

pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub struct ExportReport {
    pub bytes: usize,
    pub stride: u32,
    pub messages: usize,
    pub payload_bytes: usize,
}

/// Inline the app assets and embed the run. Raw input samples are thinned
/// (stride 2, 4, 8, ...) until the page is under `max_bytes`.
pub fn build_html(
    run: Arc<Run>,
    assets: &Path,
    max_bytes: usize,
) -> Result<(String, ExportReport), String> {
    let read = |n: &str| {
        std::fs::read_to_string(assets.join(n)).map_err(|e| {
            format!(
                "{}: {e} (build viz/ first: cd viz && npm ci && npm run build)",
                assets.join(n).display()
            )
        })
    };
    let index = read("index.html")?;
    let css = read("app.css")?;
    let js = read("app.js")?.replace("</script", "<\\/script");
    let base = messages(run, "export");
    let mut stride = 1u32;
    loop {
        let mut msgs = base.clone();
        downsample(&mut msgs, stride);
        if stride > 1
            && let Some(ServerMsg::Hello(h)) = msgs.first_mut()
        {
            h.description = format!(
                "{} [raw input samples downsampled 1/{stride} per series for export]",
                h.description
            )
            .trim()
            .to_string();
        }
        let payload = base64(&gzip_json(&msgs));
        let html = index
            .replace(r#"<link rel="stylesheet" href="app.css">"#, &format!("<style>\n{css}\n</style>"))
            .replace(
                r#"<script src="app.js"></script>"#,
                &format!("<script id=\"plausibility-run\" type=\"application/x-gzip-base64\">{payload}</script>\n<script>\n{js}\n</script>"),
            );
        if !html.contains("plausibility-run") {
            return Err("index.html lacks the app.js script tag".into());
        }
        if html.len() <= max_bytes || stride >= 1024 {
            let report = ExportReport {
                bytes: html.len(),
                stride,
                messages: msgs.len(),
                payload_bytes: payload.len(),
            };
            return Ok((html, report));
        }
        stride *= 2;
    }
}
