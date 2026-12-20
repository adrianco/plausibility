//! Fluid model of the payment system: customer load -> API -> fraud gateway
//! -> payment service in each of three zones, stepped once per simulated
//! second. Retries, timeouts and queueing couple the components so that
//! request, error, latency, queue and CPU metrics move together.

use crate::detmath;
use crate::rng::Rng;

pub const TIMEOUT_MS: f64 = 2_000.0;
pub const MAX_LATENCY_MS: f64 = 30_000.0;
/// Per-series cap on individual log lines forwarded per step.
pub const LOG_CAP: u64 = 4_000;
const RETRY_PROB: f64 = 0.9;

#[derive(Clone, Debug)]
pub struct Comp {
    pub instances: u32,
    pub cap_per_instance: f64,
    pub base_latency_ms: f64,
    pub base_err: f64,
    pub queue: f64,
    pub requests_total: u64,
    pub errors_total: u64,
    pub latency_ms: f64,
    pub throughput: f64,
    pub cpu: f64,
    /// Smoothed offered load over capacity, read by the autoscaler.
    pub util: f64,
    pub down: bool,
    pub cap_factor: f64,
    /// Latency multiplier from a slow dependency (does not consume CPU).
    pub latency_factor: f64,
    /// Log lines this step, by template (timeout, error_5xx).
    pub lines: [u64; 2],
    pub cooldown_until_ns: i64,
    /// Drained by a planned single-service drain: offered load goes to the
    /// same component in the other zones (one step later).
    pub drained: bool,
    /// Instances actually running when the capacity layer schedules pods
    /// (`[cluster]`), counting pods still draining in their termination
    /// grace period as a fraction; `None`: all `instances` run.
    pub running: Option<f64>,
}

impl Comp {
    fn capacity(&self) -> f64 {
        self.running.unwrap_or(f64::from(self.instances)) * self.cap_per_instance * self.cap_factor
    }
}

/// Result of pushing offered load through one component for one step.
struct Flow {
    ok: f64,
    timeouts: f64,
    errors: f64,
}

#[derive(Clone, Debug)]
pub struct Zone {
    pub comps: [Comp; 3],
    /// Requests waiting to be retried, by attempt number (index 0 unused).
    pub retry_buf: Vec<f64>,
    pub weight: f64,
    pub load_rps: f64,
    pub load_factor: f64,
    /// Final failures and fresh requests since the AI SRE agent last looked.
    pub window_fail: f64,
    pub window_fresh: f64,
    pub strikes: u32,
    pub shifted: bool,
    /// Shifted by a planned drain (the operator does not restore it).
    pub planned_drain: bool,
    pub agent_exported: u64,
    pub agent_queue: f64,
}

pub struct Model {
    pub zones: Vec<Zone>,
    pub base_rps: f64,
    pub start_hour: f64,
    pub time_compression: f64,
    pub diurnal_amplitude: f64,
    pub max_retries: usize,
    pub gateway_exported: u64,
    /// Load a drained component handed off this step, by zone and component.
    spill_out: [[f64; 3]; 3],
    /// Handed-off load arriving at each zone's component this step.
    spill_in: [[f64; 3]; 3],
    rng: Rng,
}

impl Model {
    pub fn new(
        base_rps: f64,
        start_hour: f64,
        time_compression: f64,
        diurnal_amplitude: f64,
        max_retries: u32,
        rng: Rng,
    ) -> Model {
        let peak = base_rps * (1.0 + diurnal_amplitude);
        let mk = |cap: f64, lat: f64, err: f64| {
            // Provision for about 45% utilisation at peak.
            let instances = ((peak / (cap * 0.45)).ceil() as u32).max(2);
            Comp {
                instances,
                cap_per_instance: cap,
                base_latency_ms: lat,
                base_err: err,
                queue: 0.0,
                requests_total: 0,
                errors_total: 0,
                latency_ms: lat,
                throughput: 0.0,
                cpu: 5.0,
                util: 0.3,
                down: false,
                cap_factor: 1.0,
                latency_factor: 1.0,
                lines: [0, 0],
                cooldown_until_ns: 0,
                drained: false,
                running: None,
            }
        };
        let mut rng = rng;
        let zones = (0..3)
            .map(|_| {
                let mut comps = [
                    mk(100.0, 12.0, 0.0002),
                    mk(80.0, 22.0, 0.0003),
                    mk(60.0, 38.0, 0.0005),
                ];
                // Counters start at a random offset, as for a long-running process.
                for c in &mut comps {
                    c.requests_total = 1_000_000 + rng.below(50_000_000);
                    c.errors_total = c.requests_total / 2000;
                }
                Zone {
                    comps,
                    retry_buf: vec![0.0; max_retries as usize + 1],
                    weight: 1.0,
                    load_rps: 0.0,
                    load_factor: 1.0,
                    window_fail: 0.0,
                    window_fresh: 0.0,
                    strikes: 0,
                    shifted: false,
                    planned_drain: false,
                    agent_exported: rng.below(10_000_000),
                    agent_queue: 0.0,
                }
            })
            .collect();
        Model {
            zones,
            base_rps,
            start_hour,
            time_compression,
            diurnal_amplitude,
            max_retries: max_retries as usize,
            gateway_exported: rng.below(100_000_000),
            spill_out: [[0.0; 3]; 3],
            spill_in: [[0.0; 3]; 3],
            rng,
        }
    }

    /// Diurnal load multiplier at simulated time `t_ns` (peak at 15:00).
    pub fn diurnal(&self, t_ns: i64) -> f64 {
        let hour = self.start_hour + (t_ns as f64 / 3.6e12) * self.time_compression;
        1.0 + self.diurnal_amplitude * detmath::cos(std::f64::consts::TAU * (hour - 15.0) / 24.0)
    }

    /// Advance the model by one second starting at `t_ns`.
    pub fn step(&mut self, t_ns: i64) {
        let d = self.diurnal(t_ns);
        // Customer demand per zone, then redistributed by traffic weights.
        let mut demand = [0.0f64; 3];
        for (z, zone) in self.zones.iter().enumerate() {
            demand[z] =
                (self.base_rps * d * zone.load_factor * (1.0 + 0.03 * self.rng.normal())).max(0.0);
        }
        let total: f64 = demand.iter().sum();
        let wsum: f64 = self.zones.iter().map(|z| z.weight).sum();
        for (z, zone) in self.zones.iter_mut().enumerate() {
            zone.load_rps = if wsum > 0.0 {
                total * zone.weight / wsum
            } else {
                demand[z]
            };
        }
        for z in 0..3 {
            self.step_zone(z);
        }
        self.hand_off();
    }

    /// Load handed off by drained components this step arrives at the same
    /// component in the zones that are not drained, in equal parts, next step.
    fn hand_off(&mut self) {
        self.spill_in = [[0.0; 3]; 3];
        for c in 0..3 {
            let out: f64 = (0..3).map(|z| self.spill_out[z][c]).sum();
            if out == 0.0 {
                continue;
            }
            let to: Vec<usize> = (0..3)
                .filter(|&z| !self.zones[z].comps[c].drained && self.zones[z].weight > 0.0)
                .collect();
            for &z in &to {
                self.spill_in[z][c] = out / to.len() as f64;
            }
        }
        self.spill_out = [[0.0; 3]; 3];
    }

    fn step_zone(&mut self, z: usize) {
        let max_retries = self.max_retries;
        let rng = &mut self.rng;
        let zone = &mut self.zones[z];
        let fresh = zone.load_rps;
        let mut classes = Vec::with_capacity(max_retries + 1);
        classes.push(fresh);
        classes.extend_from_slice(&zone.retry_buf[1..]);
        let total_in: f64 = classes.iter().sum();

        let [api, fraud, payment] = &mut zone.comps;
        let spill_in = self.spill_in[z];
        let spill_out = &mut self.spill_out[z];
        // A drained component is offered nothing from its own zone; what it
        // would have been offered is handed to its peers in other zones.
        // Without drains this is exactly `process(c, offered)`.
        let mut offer = |c: usize, comp: &mut Comp, offered: f64, rng: &mut Rng| {
            let mut x = offered;
            if comp.drained {
                spill_out[c] += x;
                x = 0.0;
            }
            if spill_in[c] != 0.0 {
                x += spill_in[c];
            }
            (x, process(comp, x, rng))
        };
        let (_, fa) = offer(0, api, total_in, rng);
        let (fraud_in, ff) = offer(1, fraud, fa.ok, rng);
        let (payment_in, fp) = offer(2, payment, ff.ok, rng);

        let total_fail =
            fa.timeouts + fa.errors + ff.timeouts + ff.errors + fp.timeouts + fp.errors;
        let frac = if total_in > 0.0 {
            (total_fail / total_in).min(1.0)
        } else {
            0.0
        };
        let mut next = vec![0.0; max_retries + 1];
        let mut final_fail = 0.0;
        for (k, n) in classes.iter().enumerate() {
            let f = n * frac;
            if k < max_retries {
                next[k + 1] = f * RETRY_PROB;
                final_fail += f * (1.0 - RETRY_PROB);
            } else {
                final_fail += f;
            }
        }
        zone.retry_buf = next;
        zone.window_fail += final_fail;
        zone.window_fresh += fresh;

        // End-to-end latency seen at the API.
        let downstream = if fraud.down || payment.down {
            TIMEOUT_MS
        } else {
            fraud.latency_ms + payment.latency_ms
        };
        api.latency_ms =
            detmath::round_to((api.latency_ms + downstream).min(MAX_LATENCY_MS), 100.0);

        // Counters and log lines.
        if api.down {
            api.lines = [0, 0];
        } else {
            api.requests_total += rng.round_count(total_in);
            api.errors_total += rng.round_count(total_fail);
            api.lines = [
                rng.round_count(ff.timeouts + fp.timeouts + fa.timeouts)
                    .min(LOG_CAP),
                rng.round_count(final_fail + fa.errors).min(LOG_CAP),
            ];
        }
        for (c, flow, offered) in [(fraud, &ff, fraud_in), (payment, &fp, payment_in)] {
            if c.down {
                c.lines = [0, 0];
                continue;
            }
            c.requests_total += rng.round_count(offered);
            c.errors_total += rng.round_count(flow.timeouts + flow.errors);
            c.lines = [
                rng.round_count(flow.timeouts).min(LOG_CAP),
                rng.round_count(flow.errors).min(LOG_CAP),
            ];
        }
    }

    /// Final failures over fresh requests since the last call, then reset.
    pub fn take_error_ratio(&mut self, z: usize) -> f64 {
        let zone = &mut self.zones[z];
        let r = if zone.window_fresh > 1.0 {
            zone.window_fail / zone.window_fresh
        } else {
            0.0
        };
        zone.window_fail = 0.0;
        zone.window_fresh = 0.0;
        r
    }
}

fn process(c: &mut Comp, offered: f64, rng: &mut Rng) -> Flow {
    if c.down {
        c.queue = 0.0;
        c.latency_ms = 0.0;
        c.throughput = 0.0;
        c.cpu = 0.0;
        c.util = 0.0;
        return Flow {
            ok: 0.0,
            timeouts: offered,
            errors: 0.0,
        };
    }
    let cap = c.capacity().max(1e-9);
    let backlog = c.queue + offered;
    let served = backlog.min(cap);
    let mut queue = backlog - served;
    let overflow = (queue - cap * 30.0).max(0.0);
    queue -= overflow;
    let wait_ms = queue / cap * 1000.0;
    let rho = (offered / cap).min(0.95);
    let noise = 1.0 + 0.04 * rng.normal();
    let lat = (c.base_latency_ms * c.latency_factor * (1.0 + 0.5 * rho / (1.0 - rho)) * noise
        + wait_ms)
        .min(MAX_LATENCY_MS);
    let timeout_frac = ((wait_ms - TIMEOUT_MS) / TIMEOUT_MS).clamp(0.0, 1.0);
    let timeouts = served * timeout_frac + overflow;
    let completed = served * (1.0 - timeout_frac);
    let errors = completed * c.base_err;
    c.queue = queue;
    c.latency_ms = detmath::round_to(lat.max(0.0), 100.0);
    c.throughput = detmath::round_to(served, 10.0);
    c.util = 0.7 * c.util + 0.3 * (offered / cap);
    c.cpu = detmath::round_to(
        (3.0 + 92.0 * (served / cap).min(1.0) + 1.5 * rng.normal()).clamp(0.0, 100.0),
        10.0,
    );
    Flow {
        ok: completed - errors,
        timeouts,
        errors,
    }
}
