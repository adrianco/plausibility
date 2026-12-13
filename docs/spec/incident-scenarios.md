# Incident-derived scenarios (held-out evaluation)

12 December 2026 · scenarios in `scenarios/incidents/` · STATUS.md next step 1 (realism)

The scenarios in `scenarios/` were mostly written from the checks' own definitions, so their detection numbers are a best case. The six scenarios here were written from public incident reports instead. Each file's header gives the incident, its date, the public source, which telemetry failure it models and what was simplified. They use the existing scenario format with no new simulator features.

They are **held out**: none was used while tuning any filter (hot path, cold path M5 and M6, control filter M7, model filter M8). They live in a subdirectory so that they are not part of the golden corpus (`scripts/golden.sh` reads `scenarios/*.toml` only) or the simulator's scenario-count test.

## Expectations, written before running

Written from the incident narratives, committed before any filter was run on these scenarios. "Truth" is the simulator's labelling, which follows from the scenario file: injections, plus the injections the simulator derives from faults (a `zone_failure` reads zero on the failed component's throughput, CPU and latency; error-log floods above budget are `too_rapid`).

| Scenario | Incident | What a good filter does | Risks named in advance |
| --- | --- | --- | --- |
| `aws-kinesis-2020` | AWS Kinesis, us-east-1, 25 Nov 2020 | `degradation` on zone a's path (canary a, lag drift) during the ramp; `delayed` on every zone-a series (hot path) during the minute-late delivery | The 60 s delay's first gap may raise `MISSING` (inside the injection window, so not a false positive). The autoscaler acting on delayed metrics is not labelled in truth; the control filter should hold or flag its actions on low-confidence inputs, and that will score as a false positive |
| `cloudflare-waf-2019` | Cloudflare WAF regex, 2 Jul 2019 | Nothing to flag: the telemetry is true. No cold-path flags while api capacity falls in every zone at once | Cross-zone checks (coordination, value drift) could mistake a change shared by all zones for a sensor fault less than one in a single zone; flow checks could flag the onset |
| `slack-2021` | Slack, 4 Jan 2021 | `degradation` in every zone, from the canaries (checked against their contract, needing no peers) | Value drift is peer-relative and every zone degrades together, so only lag, interval and canaries can see it. The fall of CPU under packet loss is true, so nothing should flag it; the misleading part is semantic and outside the sensor filters |
| `facebook-2021` | Facebook backbone and BGP, 4 Oct 2021 | `missing` on every series (hot path); no cold-path flag on silent series | The derived `zeroed` injections cannot be detected: no sample arrives while the zone is down. After restoration, canary `lost` sequence numbers and restarted counters could raise flags past the injection's grace; the restoration surge is real |
| `datadog-2023` | Datadog multi-region connectivity, 8 Mar 2023 | `degradation` (canaries) in the first phase, `delayed` (hot path) in the second, `out_of_order` (hot path) in the backfill | Two-minute delays exceed staleness, so `MISSING` will appear (inside the window). Canary and lag baselines relearned during the delay could flag after the end |
| `cloudflare-leap-second-2017` | Cloudflare DNS leap second, 1 Jan 2017 | `out_of_order` on every series that samples during the repeated second | Series with intervals of 5 s or 10 s may have no sample in the 2 s window and so cannot be detected; a 1 s step back may also be absorbed by lag baselines as a step |

## Results

See "Results" below (added after the run).
