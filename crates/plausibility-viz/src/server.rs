//! HTTP and WebSocket server.
//!
//! - `GET /` and the static assets from the `viz/dist` build.
//! - `GET /api/scenarios`, `GET /api/runs`: what can be played.
//! - `GET /api/export?run=NAME`: the self-contained HTML for a recorded run.
//! - `GET /ws?mode=live&scenario=NAME&seed=N&speed=S` runs the simulator
//!   in-process and feeds `plausibility-core`, paced at `speed` simulated
//!   seconds per wall second; `GET /ws?mode=replay&run=NAME&speed=S` replays
//!   a recorded run directory. Control messages: play, pause, speed, seek.

use crate::engine::Engine;
use crate::export;
use crate::protocol::{Batch, ClientMsg, Hello, PROTOCOL_VERSION, ServerMsg, State, clamp_speed};
use crate::run::{Run, RunData, child_dir};
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State as AxState};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Pacing period.
pub const TICK: Duration = Duration::from_millis(50);
/// Health message period (wall time).
pub const HEALTH_EVERY: Duration = Duration::from_millis(500);
/// Simulated time per fast-forward batch during a seek.
pub const SEEK_CHUNK_NS: i64 = 20_000_000_000;

#[derive(Clone, Debug)]
pub struct Config {
    pub scenarios: PathBuf,
    pub runs: PathBuf,
    pub assets: PathBuf,
}

pub fn router(cfg: Config) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/app.js", get(app_js))
        .route("/app.css", get(app_css))
        .route("/api/scenarios", get(scenarios))
        .route("/api/runs", get(runs))
        .route("/api/export", get(export_run))
        .route("/ws", get(ws))
        .with_state(Arc::new(cfg))
}

type St = AxState<Arc<Config>>;

fn asset(cfg: &Config, name: &str, ctype: &'static str) -> Response {
    match std::fs::read(cfg.assets.join(name)) {
        Ok(b) => (
            [
                (header::CONTENT_TYPE, ctype),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            b,
        )
            .into_response(),
        Err(e) => (
            StatusCode::NOT_FOUND,
            format!(
                "{}: {e}\nBuild the app first: cd viz && npm ci && npm run build\n",
                cfg.assets.join(name).display()
            ),
        )
            .into_response(),
    }
}

async fn index(AxState(c): St) -> Response {
    asset(&c, "index.html", "text/html; charset=utf-8")
}
async fn app_js(AxState(c): St) -> Response {
    asset(&c, "app.js", "text/javascript; charset=utf-8")
}
async fn app_css(AxState(c): St) -> Response {
    asset(&c, "app.css", "text/css; charset=utf-8")
}

#[derive(Serialize)]
pub struct ScenarioInfo {
    pub name: String,
    pub description: String,
    pub duration_s: f64,
    pub seed: u64,
}

pub fn list_scenarios(dir: &std::path::Path) -> Vec<ScenarioInfo> {
    let mut v: Vec<ScenarioInfo> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .filter_map(|p| plausibility_sim::Scenario::load(&p).ok())
        .map(|s| ScenarioInfo {
            name: s.name,
            description: s.description,
            duration_s: s.duration_s,
            seed: s.seed.unwrap_or(1),
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

async fn scenarios(AxState(c): St) -> Response {
    axum::Json(list_scenarios(&c.scenarios)).into_response()
}

pub fn list_runs(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            crate::run::INPUT_NAMES.iter().any(|n| p.join(n).is_file())
                && p.join("truth.jsonl").is_file()
        })
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    v.sort();
    v
}

async fn runs(AxState(c): St) -> Response {
    axum::Json(list_runs(&c.runs)).into_response()
}

fn scenario_path(cfg: &Config, name: &str) -> Option<PathBuf> {
    if name.contains(['/', '\\']) || name.starts_with('.') {
        return None;
    }
    let direct = cfg.scenarios.join(format!("{name}.toml"));
    if direct.is_file() {
        return Some(direct);
    }
    // Scenario files may be named differently from their `name`.
    std::fs::read_dir(&cfg.scenarios)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| plausibility_sim::Scenario::load(p).is_ok_and(|s| s.name == name))
}

#[derive(Deserialize, Debug, Default)]
pub struct WsQuery {
    pub mode: Option<String>,
    pub scenario: Option<String>,
    pub seed: Option<u64>,
    pub run: Option<String>,
    pub speed: Option<f64>,
    /// Replay: ignore any recorded output and compute verdicts in-process.
    pub compute: Option<bool>,
}

/// Load the run a WebSocket query names (blocking: may run the simulator).
pub fn load(cfg: &Config, q: &WsQuery) -> Result<(String, RunData), String> {
    match q.mode.as_deref().unwrap_or("live") {
        "live" => {
            let name = q.scenario.as_deref().unwrap_or("zone-failure-retry-storm");
            let p = scenario_path(cfg, name).ok_or_else(|| format!("unknown scenario {name}"))?;
            Ok(("live".into(), RunData::simulate(&p, q.seed)?))
        }
        "replay" => {
            let name = q.run.as_deref().ok_or("replay needs run=NAME")?;
            let dir = child_dir(&cfg.runs, name).ok_or_else(|| format!("unknown run {name}"))?;
            Ok((
                "replay".into(),
                RunData::load_dir(&dir, !q.compute.unwrap_or(false))?,
            ))
        }
        m => Err(format!("unknown mode {m}")),
    }
}

#[derive(Deserialize)]
struct ExportQuery {
    run: String,
}

async fn export_run(AxState(c): St, Query(q): Query<ExportQuery>) -> Response {
    let res = tokio::task::spawn_blocking(move || {
        let dir = child_dir(&c.runs, &q.run).ok_or_else(|| format!("unknown run {}", q.run))?;
        let run = Arc::new(Run::new(RunData::load_dir(&dir, true)?));
        export::build_html(run, &c.assets, 15 * 1024 * 1024).map(|(h, _)| (q.run, h))
    })
    .await;
    match res {
        Ok(Ok((name, html))) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{name}.html\""),
                ),
            ],
            html,
        )
            .into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, e).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn ws(AxState(c): St, Query(q): Query<WsQuery>, up: WebSocketUpgrade) -> Response {
    up.max_message_size(1 << 20)
        .on_upgrade(move |sock| session(sock, c, q))
}

async fn send(sock: &mut WebSocket, m: &ServerMsg) -> bool {
    let text = serde_json::to_string(m).expect("messages serialise");
    sock.send(Message::Text(text.into())).await.is_ok()
}

/// Pacing state of one session.
pub struct Pacer {
    pub engine: Engine,
    pub playing: bool,
    pub speed: f64,
    /// Simulated clock (ns); the engine is advanced to it every tick.
    pub t: f64,
    pub end_sent: bool,
}

impl Pacer {
    pub fn new(engine: Engine, speed: f64) -> Pacer {
        let t = engine.start_ns() as f64;
        Pacer {
            engine,
            playing: true,
            speed: clamp_speed(speed),
            t,
            end_sent: false,
        }
    }

    fn duration(&self) -> i64 {
        self.engine.run().data.duration_ns
    }

    /// Advance by `wall` of wall-clock time; returns the batch (possibly empty).
    pub fn step(&mut self, wall: Duration) -> Batch {
        let mut b = Batch::default();
        if !self.playing || self.engine.is_done() {
            b.t = self.engine.clock().max(self.engine.start_ns());
            return b;
        }
        self.t += wall.as_secs_f64() * self.speed * 1e9;
        let target = if self.t as i64 >= self.duration() {
            i64::MAX
        } else {
            self.t as i64
        };
        self.engine.advance(target, &mut b);
        b.t = (self.t as i64).min(self.duration());
        b
    }

    /// Seek: reset and fast-forward to `t_ns` in chunks (each a batch with `ff`).
    pub fn seek(&mut self, t_ns: i64) -> Vec<Batch> {
        let t_ns = t_ns.clamp(self.engine.start_ns(), self.duration());
        self.engine.reset();
        self.end_sent = false;
        let mut out = Vec::new();
        let mut t = self.engine.start_ns();
        loop {
            t = (t + SEEK_CHUNK_NS).min(t_ns);
            let mut b = Batch {
                ff: true,
                ..Batch::default()
            };
            self.engine.advance(t, &mut b);
            b.t = t;
            out.push(b);
            if t >= t_ns {
                break;
            }
        }
        self.t = t_ns as f64;
        out
    }

    pub fn state(&self) -> State {
        State {
            playing: self.playing,
            speed: self.speed,
            t: (self.t as i64).min(self.duration()),
            done: self.engine.is_done(),
        }
    }

    /// Apply a control message; returns batches to send (seek) .
    pub fn control(&mut self, m: ClientMsg) -> Vec<Batch> {
        match m {
            ClientMsg::Play => {
                self.playing = true;
                Vec::new()
            }
            ClientMsg::Pause => {
                self.playing = false;
                Vec::new()
            }
            ClientMsg::Speed { factor } => {
                self.speed = clamp_speed(factor);
                Vec::new()
            }
            ClientMsg::Seek { t_ns } => self.seek(t_ns),
        }
    }
}

async fn session(mut sock: WebSocket, cfg: Arc<Config>, q: WsQuery) {
    let speed = q.speed.unwrap_or(30.0);
    let loaded =
        tokio::task::spawn_blocking(move || load(&cfg, &q).map(|(m, d)| (m, Run::new(d)))).await;
    let (mode, run) = match loaded {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => {
            send(&mut sock, &ServerMsg::Error { message: e }).await;
            return;
        }
        Err(e) => {
            send(
                &mut sock,
                &ServerMsg::Error {
                    message: e.to_string(),
                },
            )
            .await;
            return;
        }
    };
    let run = Arc::new(run);
    let engine = Engine::new(run.clone());
    let mut p = Pacer::new(engine, speed);
    let d = &run.data;
    let hello = ServerMsg::Hello(Hello {
        protocol: PROTOCOL_VERSION,
        mode,
        scenario: d.scenario.clone(),
        seed: d.seed,
        start_ns: p.engine.start_ns(),
        duration_ns: d.duration_ns,
        speed: p.speed,
        computed: run.computed(),
        source: d.source.clone(),
        description: d.description.clone(),
        layers: run.layers,
        notes: d.notes.clone(),
        source_url: d.source_url.clone(),
    });
    if !send(&mut sock, &hello).await || !send(&mut sock, &ServerMsg::Meta(run.meta.clone())).await
    {
        return;
    }
    if !send(&mut sock, &ServerMsg::State(p.state())).await {
        return;
    }
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last = Instant::now();
    let mut last_health = Instant::now();
    let mut health_t = p.t;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let now = Instant::now();
                let b = p.step(now - last);
                last = now;
                if (!b.is_empty() || p.playing) && !send(&mut sock, &ServerMsg::Batch(b)).await {
                    return;
                }
                if now - last_health >= HEALTH_EVERY {
                    let rate = (p.t - health_t) / 1e9 / (now - last_health).as_secs_f64();
                    health_t = p.t;
                    last_health = now;
                    if !send(&mut sock, &ServerMsg::Health(p.engine.health(rate))).await { return; }
                }
                if p.engine.is_done() && !p.end_sent {
                    p.end_sent = true;
                    p.playing = false;
                    if !send(&mut sock, &ServerMsg::Health(p.engine.health(0.0))).await { return; }
                    if !send(&mut sock, &ServerMsg::End { t: p.engine.clock().min(d.duration_ns) }).await { return; }
                    if !send(&mut sock, &ServerMsg::State(p.state())).await { return; }
                }
            }
            msg = sock.recv() => {
                let Some(Ok(msg)) = msg else { return };
                let Message::Text(text) = msg else { continue };
                match serde_json::from_str::<ClientMsg>(&text) {
                    Ok(m) => {
                        let seek = matches!(m, ClientMsg::Seek { .. });
                        let batches = p.control(m);
                        if seek {
                            if !send(&mut sock, &ServerMsg::Reset { t: p.state().t }).await { return; }
                            for b in batches {
                                if !send(&mut sock, &ServerMsg::Batch(b)).await { return; }
                            }
                            if !send(&mut sock, &ServerMsg::Health(p.engine.health(0.0))).await { return; }
                            last = Instant::now();
                        }
                        if !send(&mut sock, &ServerMsg::State(p.state())).await { return; }
                    }
                    Err(e) => {
                        if !send(&mut sock, &ServerMsg::Error { message: format!("bad control message: {e}") }).await { return; }
                    }
                }
            }
        }
    }
}
