# 19. Cold-path false positives: confirmation times, recovery steps, path steps

Status: accepted · 12 December 2026 · STATUS.md next step 2 · amended 16 and 17 December 2026 (canary resume, log-series lag floor, shorter path hold)

## Context

STATUS.md listed the cold path's false positives under zone failure, on `messy-clean` (clock-skew `DEGRADATION`), on `planned-drain`, and a `slow-leak` count of 586 samples where cold-path.md recorded 68. Each was traced to one check, one series and one time (cold-path.md, "False positives, December 2026"). They had seven causes:

1. **Hazard 10, value metric: the drift's end looked like a drift.** When a value drift ends abruptly (the fault clears), the series steps back to agreement with its peers. Its baseline had been relearned while it disagreed, so the return reads as a drift the other way, alarming every few samples until the run ends. This caused 518 of slow-leak's 527 samples in seed 4 and 461 of single-degradation's 468 in seed 3.
2. **The slow-leak 68 versus 586 discrepancy.** Commit `9d531fd` (between M6 and `934dd72`) replaced `now - last_t` with `now.saturating_sub(last_t)` in `St::active` to fix a debug-build overflow. `h10_peer_relative` judged peers active at the series' *previous* sample time, which is `i64::MIN` on a series' first sample. The release build wrapped that to a large positive difference (peers inactive); saturating made it the minimum (peers active). One extra value observation per series moved a baseline's learning window in slow-leak seed 4 enough that it was relearned during the drift, so cause 1 struck there. With the wrapping arithmetic restored the count is 68 again (seed 4: 9).
3. **Hazard 10, interval metric on log series.** A log template's series reports when lines arrive, so its spacing follows the rate of what it logs. Error logs that stop after an outage read as interval drift.
4. **Hazard 10, lag after a clock step.** After `messy-clean`'s 350 ms clock correction on zone c's agent, most series stepped and were relearned, but a pod whose lag sigma was larger saw only about 2 to 3 sigma, too little to count as a step. It alarmed for the rest of the run (181 samples in seed 4).
5. **Flow (hazard 4) at a step in flow.** A counter's 10 s rate lags a sudden change that the throughput gauges show at once, so the triad disagrees for a few seconds at an outage's onset (zone failure). Separately, a flow baseline learned while its triad's partners had stopped (a scale to zero), absorbing the counter's decaying rate; after the scale-out the measure disagreed with its own baseline (planned-drain seed 4, 50 samples).
6. **Coordination (hazard 9) at an outage's onset.** When payment fails in zone a, api latency in zone a jumps tenfold in a second, before the colocated CPU, queue and throughput gauges (5 to 10 s intervals) have moved. For those seconds the series is the odd one out in a quiet neighbourhood.
7. **Hazard 10 value baselines after a drain.** A drain or scale to zero of `fraud.c` also moves the load of `payment.c` to the other zones' payment, but only fraud's value baselines were relearned, and `scale_to_zero` was not among the actions that relearn.

## Decision

1. **Value recovery is a step.** The value metric is relative to the series' peers, so agreement is 0. A value drift alarm that points from the baseline towards 0, with the reading nearer 0 than the baseline, is relearned as a step and not flagged. (Also starting a new alarm episode whenever the alarm direction reverses was tried; it changed no count on seeds 1 to 10 and was left out.)
2. **Peers are judged at the current sample's arrival** in `h10_peer_relative`, not at the series' previous sample.
3. **No interval baseline for log series.** Their lag and hazard-rate baselines stay.
4. **Path steps.** A lag drift alarm is relearned as a step when at least `path_step_min` (3) other series on the same path (the zone's agent) recorded a lag step in the same direction within `path_step_window_ns` (60 s), or within `step_len + 4` of the series' own intervals if that is longer. A clock step or path change moves every series' lag at once, and most of them read it as a step.
5. **Flow confirmation and complete triads.** A flow disagreement is published only after it has lasted `flow_confirm_ns` (10 s, one rate window). A flow baseline learns only while every member of one of its triads is reporting.
6. **Coordination confirmation.** A value coordination finding is published only after the series has been the odd one out for `coord_confirm_ns` (10 s). Metadata coordination is unchanged.
7. **Control actions relearn downstream components.** `scale_to_zero` joins the actions that relearn value baselines, and for a component target the components it calls in its zone, directly or not, are relearned too.

No hot-path semantics change.

## Consequences

- False-positive samples with the cold path, 5 seeds (before, then after): zone-failure-retry-storm 50 to 4, messy-clean 261 to 68, planned-drain 133 to 0, slow-leak 586 to 35, single-degradation 540 to 15, forgotten-drain 16 to 0, pipeline-degradation 13 to 9. Detection on all scenarios and seeds is unchanged.
- Time to detect a redundant-measure corruption rises by the confirmation time, from about 10 s to about 20 s (worst per seed).
- **Lost:** without the metadata check (`--checks` without `metadata`), the value coordination check now detects 5/15 rather than 10/15 injections in `canary-version-mismatch`. Those five were found in the first seconds of a zone-wide rescale, when latency (1 s interval) had been rescaled and the colocated CPU (10 s interval, also rescaled) had not yet reported: the same onset transient that caused the zone-failure false positives. With the default checks, metadata detects all 15, as before. `single-coordination` without metadata stays at 15/20.
- A degradation that drives a series from a disagreement with its peers back through agreement would be relearned at the crossing; no scenario does this.
- A path degradation whose lag ramps fast enough that several series read it as steps has more of its lag alarms relearned. `pipeline-degradation` is unchanged (5/5, 12 to 14 s); its canaries detect it in any case.

## Amendment, 16 December 2026: a canary's gap is reported once

Found by the incident scenarios: a canary returning from a long outage reported every sequence number it missed as a separate loss, which re-armed its path hold and flagged every series on the path for 8 more intervals after the data was back. Now a resume after a silence already reported, or after a gap longer than 3 intervals, counts its lost numbers as one outcome; the resume clears the silence's outcomes and ends the path hold the silence armed; and only a new failure (the newest outcome) arms or extends a path hold. Also fixed: `silent` never fired for a canary that had not failed before (`now - i64::MIN` wrapped in release builds). Cold-path false-positive samples, seeds 1 to 5: facebook-2021 6 532 to 53, aws-kinesis-2020 2 093 to 147; the other incidents and nine golden scenarios (seeds 1 to 10) unchanged, detection unchanged. Rules in docs/spec/cold-path.md (canaries).

## Amendment, 17 December 2026: log-series lag floor

Status: accepted. The lag baseline of a log series gets a sigma floor of one agent flush period, 200 ms (`H10Config::log_lag_min_sigma_ms`), instead of the metrics' 20 ms. A log line's lag includes where it fell in the flush window and how many lines queued with it, so a burst of lines moves lag by up to about a flush period with nothing wrong on the path: in zone-failure seed 1 a timeout-log flood moved it from about 45 to 164 ms. A degraded path moves it by seconds (the degradation injections use 3 000 to 8 000 ms), still at least 15 sigma. A 100 ms floor was tried first and made things worse: the burst became a slow drift (z of 1.2 to 1.6 against an allowance of 1) instead of a step, and the hold carried it past the burst.

Cold-path false-positive samples, nine golden scenarios, seeds 1 to 10: 414 to 279 (clean-run 59 to 0, single-zeroed 7 to 0, single-coordination 7 to 0, zone-failure 11 to 0, the rest lower). Incident set 1, seeds 1 to 5: cloudflare-waf 79 to 16, leap-second 23 to 16, facebook 53 to 45. Detection unchanged everywhere. For information only, since set 2 is no longer held out after this change: fastly-2021 246 to 18, the other three unchanged.

## Amendment, 17 December 2026: shorter path hold after recovery

Status: accepted. A canary path's hold now ends after `canary_path_failures` (3) consecutive clean deliveries, the number of failures that arms it, instead of a full window (6): about 15 s instead of 30 s at a 5 s canary interval. aws-kinesis-2020 false-positive samples 147 to 15 (seeds 1 to 5); every golden scenario and the other set-1 incidents unchanged, detection unchanged. For information (set 2 is no longer held out): aws-us-east-1-2021 146 to 15; gcp-network-2019 unchanged at 62, a residual with another cause (per-series drift holds after a two-zone degradation, not the canary path).
