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

Run on 12 December 2026, seeds 1 to 5, after the expectations above were committed (`519ca48`): `plausibility-cold assess --scenarios scenarios/incidents --names ... --seeds 1-5`, and `plausibility-control assess` and `plausibility-model assess` with `--contracts contracts/sim`. The cold path was run at the base commit and with ADR 19's changes; detection is the same in both, and nothing was tuned on these scenarios.

**Detection (sensor hazards, 5 seeds).**

| Scenario | Hazard | Hot path alone | With cold path | Expected? |
| --- | --- | --- | --- | --- |
| aws-kinesis-2020 | degradation | 0/5 | 5/5 (worst time to detect 8 to 63 s) | yes |
| | delayed | 5/5 | 5/5 (60 s, the delay itself) | yes |
| | too_rapid (derived: backlog bursts when the delay ends) | 90/90 | 90/90 | not predicted |
| cloudflare-waf-2019 | too_rapid (derived: error-log flood) | 15/15 | 15/15 | not predicted |
| slack-2021 | degradation | 0/5 | 5/5 (16 to 20 s) | yes |
| facebook-2021 | missing | 5/5 | 5/5 | yes |
| | zeroed (derived from the zone failures) | 0/15 | 0/15 | **miss, predicted**: no sample arrives while everything is down, so there is nothing to read as zero |
| datadog-2023 | degradation | 0/5 | 5/5 (8 to 9 s) | yes |
| | delayed | 5/5 | 5/5 (120 s, the delay itself) | yes |
| | out_of_order | 5/5 | 5/5 | yes |
| | too_rapid (derived) | 270/270 | 270/270 | not predicted |
| cloudflare-leap-second-2017 | out_of_order | 5/5 | 5/5 (0.1 to 0.5 s) | yes; the injection counts as detected once any of its series is flagged, so the predicted misses on 5 s and 10 s series are not visible in this score |

Every labelled hazard was detected except the predicted `zeroed` miss. Detection of `degradation` relies on the canaries' contract checks; the path-wide cases (slack-2021, datadog-2023) have no healthy peer zone, and value drift could not have seen them.

**False-positive samples (cold path, 5 seeds).**

| Scenario | Hot alone | Cold, base | Cold, ADR 19 | Where |
| --- | --- | --- | --- | --- |
| aws-kinesis-2020 | 0 | 2 093 | 2 093 (5.7e-3) | About 400 per seed, `DEGRADATION` on every zone-a series 60 to 120 s after the delay ends (2 160 to 2 220 s). When the 60 s delay stops, the zone-a canary records `lag` failures for the backlog and then `lost` sequence numbers (2 100 to 2 160 s in seed 1), which flag its whole path for 8 intervals. The scorer's grace after an injection is 3 intervals (30 s), shorter than the delay, so samples emitted during the delay arrive after it. Partly a real path disturbance that truth does not label, partly a flag held past it |
| facebook-2021 | 0 | 6 532 | 6 532 (1.9e-2) | About 1 300 per seed, `DEGRADATION` on every series in every zone at 2 730 to 2 770 s, just after restoration. **Predicted risk:** when each zone's canary resumes, the jump in its sequence numbers is recorded as `lost` (six records per path at 2 700 s in seed 1), and three delivery failures in the last six flag the whole path for 8 intervals. That gap was already reported as `MISSING` and `silent`; counting its lost numbers again after the resume is the flaw |
| cloudflare-waf-2019 | 15 | 228 | 79 (1.3e-4) | 7 to 35 per seed. The hot path's 15 (3 per seed) are `CORRUPT` on `api.latency_ms` in each zone at the 900 s onset: the true latency jump exceeds the configured `max_step`. The cold path adds `DEGRADATION` on api error and timeout log series (lag). No cross-zone check (coordination, value drift, zeroed) fired on the global change |
| slack-2021 | 0 | 93 | 16 (4.7e-5) | A few `DEGRADATION` samples per seed, held on degraded series (the gateway's `otelgw.exported_total`, `fraud.instances`) just past the injection's scoring window |
| datadog-2023 | 0 | 17 | 11 (4.9e-5) | |
| cloudflare-leap-second-2017 | 0 | 23 | 23 (6.6e-5) | One log series' lag, as in clean-run seed 3 |

Two of the six scenarios exposed a real weakness that the scenarios written from the checks did not: **canary loss counted after a long silence or a long delay** flags whole paths after the event. It was named as a risk in advance for facebook-2021. It is not fixed here, because fixing it on a held-out scenario would make that scenario a tuning scenario. A candidate rule: lost sequence numbers older than the `silent` threshold, or arriving in the resume after a reported silence, count once as one failure, not one per number.

**Control filter (M7) and model filter (M8), held out.** No control or model hazards are scripted in these scenarios, so only false positives can be measured, and several expectations could not be tested: the simulated autoscaler took no action under aws-kinesis-2020's 1.5x surge or slack-2021's 1.6x surge (its triggers were not crossed), so "acting on stale metrics" and "scaling down on falling CPU" did not occur. Results, flagged clean verdicts over all clean verdicts:

| Scenario | Control filter | Model filter |
| --- | --- | --- |
| cloudflare-waf-2019 | 6/165: `unsafe_action` holds on `autoscaler/scale_out` | 17/174: `model_mismatch` on `autoscaler/scale_in` |
| facebook-2021 | 0/15 | 0/15 |
| the other four | no controller actions | no controller actions |

In cloudflare-waf-2019 the autoscaler keeps scaling api out during CPU saturation that more instances cannot fix, then scales in when the capacity returns. Holding those scale-outs and finding the scale-ins' effect mismatched is arguably right for the incident (the cause was a regular expression, not load), but truth does not label them, so they count as false positives. The control filter also flagged all 15 derived `zeroed` injections in facebook-2021 as low-confidence inputs to the controllers that read them.

**What this says about realism.** On incident-derived scenarios the filters detected what the narratives predicted, and the false-positive rate of the cold path ranged from 5e-5 to 1.9e-2, against 1e-5 to 1e-4 on the scenarios written from the checks. Those rates are dominated by one rule (canary loss) on two scenarios.

## Update, 16 December 2026: canary rule fixed

The candidate rule above is implemented, with two additions found while testing it: the `silent` outcomes of a reported silence are cleared when the canary resumes (they kept the path armed after it), and only a new failure arms or extends a path hold, which a full window (6) of clean deliveries ends. Cold-path false positives, seeds 1 to 5: facebook-2021 6 532 to 53, aws-kinesis-2020 2 093 to 147. Detection is unchanged on all six, and false positives on the other four are unchanged. These six scenarios are tuning scenarios from now on; held-out evaluation needs new ones.

## Replay pages

Each scenario carries `source_url` (the report) and `[[note]]` entries (`at_s`, `text`): narrative notes that follow the report and do not change the simulation (seed 1 input and truth are byte-identical with and without them). `scripts/incidents.sh` simulates every scenario at seed 1, runs the cold path, control and model filters, and exports one self-contained replay per incident to `docs/incidents/<name>.html`; `docs/incidents.html` is the index, published on GitHub Pages. The replay shows the current note above the page and numbered markers on the timeline. A run directory holding `scenario.toml` supplies the description, notes and source link to `plausibility-viz export --run`, and the page then shows no local paths.

## Set 2: held out, 17 December 2026

The first six are tuning scenarios now (the canary rule was fixed on them), so held-out evaluation needs new incidents. These four were written from public reports on 17 December 2026, after the canary fix, and their expectations below were committed before any filter was run on them. Nothing will be tuned on them; the first set's replay pages and notes conventions apply.

| Scenario | Incident | What a good filter does | Risks named in advance |
| --- | --- | --- | --- |
| `fastly-2021` | Fastly, 8 Jun 2021 | Nothing to flag but the derived error-log floods (`too_rapid`, hot path): api capacity falls to 15% in every zone at once and the telemetry is true. No cold-path flags during or after | The same risks as `cloudflare-waf-2019`, at a deeper loss (85% against 80%) and a shorter outage: cross-zone checks have no healthy zone to compare with; the onset and the step back may trip flow or drift checks; the control filter may hold the autoscaler's true reactions |
| `cloudflare-analytics-2023` | Cloudflare control plane and analytics, 2 Nov 2023 | `degradation` (canaries, cold path) in the two minutes before the loss; `missing` on every series (hot path) for 15 minutes; `out_of_order` (hot path) in the backfill. No `ZEROED` or `COORDINATION`: the services are healthy and nothing arrives to judge | Silence from every series at once resembles `facebook-2021` without the fault: if the cold path infers zero from silence it raises `ZEROED` with no truth behind it. After the return, canaries resume after a reported silence (the case fixed on 16 December) and the backfill's held samples may look like lag degradation past the window |
| `gcp-network-2019` | Google Cloud networking, 2 Jun 2019 | `degradation` on zones a and b (canaries and lag, cold path) for the 20 minutes; the real capacity loss in a and b not flagged; zone c clean | Two of three zones degrade together, so a peer median moves toward the degraded zones and zone c may look like the outlier (drift on zone c is a false positive). The capacity loss is true but coincides with the degradation, so value flags on a and b during the window score as detections of degradation, not as errors, and after it they are false positives |
| `aws-us-east-1-2021` | AWS us-east-1, 7 Dec 2021 | `degradation` on zone a's path during the first five minutes; `delayed` on every zone-a series (hot path) for the 90 s late delivery; `MISSING` at the first gap inside the window | Closest to `aws-kinesis-2020`, a tuning scenario now, so a good result here is weaker evidence than on the other three. Backlog drain after a 90 s delay is longer than the 60 s fixed on Kinesis; the path-hold end rule (six clean canaries) should still clear it within about 30 s of on-time delivery. The slow dependency is real latency, not a telemetry fault, and should not be flagged |

### Set 2 results, 17 December 2026 (held out, nothing tuned)

Run after the expectations above were committed (`1288a1f`), at `b6a7d0f`: `plausibility-cold assess`, `plausibility-control assess` and `plausibility-model assess` (`--contracts contracts/sim`), seeds 1 to 5.

| Scenario | Detection (with cold path) | Cold-path false positives (samples) | Control: clean actions held | Model: clean verdicts flagged |
| --- | --- | --- | --- | --- |
| fastly-2021 | too_rapid 27/27 | 246 (5.2e-4); hot path alone 15 | 0/240 | 29/255 (`model_mismatch`) |
| cloudflare-analytics-2023 | degradation 5/5, missing 5/5, out_of_order 5/5 | 0 | none attempted | none |
| gcp-network-2019 | degradation 10/10 | 62 (1.5e-4) | 0/10 | 0 |
| aws-us-east-1-2021 | degradation 5/5, delayed 5/5, too_rapid 90/90 | 146 (3.0e-4) | none attempted | none |

Every detectable injection was detected, as on the tuning set; the degradations needed the cold path (hot path alone 0 of 25). Against the expectations:

- **cloudflare-analytics-2023**: no `ZEROED` from silence, no false positives. The risk named in advance (inferring zero from silence; canaries resuming after a reported silence) did not occur, which is evidence that the 16 December canary fix generalises.
- **fastly-2021**: no cross-zone false positives from a change shared by every zone. 110 of seed 5's 120 false-positive samples are lag `DEGRADATION` on one log series (`api.log.error_5xx`, zone a) at the onset of the error flood: the known log-series lag case (STATUS next step 2), now seen on held-out data. The 29 model verdicts are `model_mismatch` on autoscaler actions whose effect did not follow: adding capacity did not reduce errors because the cause was a bug, not load. The model was in fact wrong, but truth does not label it, so it scores as false.
- **gcp-network-2019** and **aws-us-east-1-2021**: path-level `DEGRADATION` held 20 to 30 s past the injection's end (seed 4 of gcp, seed 2 of aws: every zone-b or zone-a series in the minute after). The path hold ends after a full window of clean canaries (6 at 5 s, about 30 s) while the scorer's grace is 3 expected intervals (3 s for 1 s series); on aws the 90 s backlog is still draining when the window closes. The same residual as aws-kinesis-2020's 147.
- **Rates**: 0 to 5.2e-4 per clean sample, against 6.6e-5 to 1.9e-2 for set 1 before the canary fix and 4.9e-5 to 4.0e-4 after it.

Not changed in response: the path-hold length and log-series lag are left as they are here, so that these numbers stay held-out results. Any fix is checked on set 1 and the golden scenarios and needs a new held-out set to claim improvement.
