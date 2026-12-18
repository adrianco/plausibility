# Stream and corpus formats

Version 1 · 10 December 2026 (template clusters added 12 December 2026, hot-path.md revision 7)

All files are JSON Lines (one JSON object per line, UTF-8). They are shared by the simulator, the Lean model, the Rust and Go hot paths, the scorer and the visualiser.

## Encoding rules

- `series` and `seq` are u64 and are encoded as decimal **strings** (JSON numbers lose precision above 2^53).
- Times (`*_ns`) are i64 JSON numbers. Simulated times stay below 2^53.
- f64 values are JSON numbers, or the strings `"NaN"`, `"+Inf"`, `"-Inf"`. Writers SHOULD use shortest round-trip form; readers MUST accept any JSON number form (`0`, `0.0`, `1.5e4`, `1e+300`) and round correctly to the nearest double. Negative zero is written `-0.0`.
- Conformance compares **parsed** records field by field, with f64 compared by bit pattern (all NaNs equal to each other), not the bytes of the file. Writers SHOULD emit keys in the order shown.

## Input stream (`input.jsonl`)

The first line is the threshold table; then events in arrival order.

```json
{"kind":"config","threshold_version":1,"max_series":1048576,"global_budget":4294967295,"cold_enabled":false,
 "default":{"kind":"gauge","min":"-Inf","max":"+Inf","max_step":"+Inf","expected_interval_ns":10000000000,
            "stale_factor":3,"infrequent_factor":2,"lag_floor_ns":2000000000,"lag_factor":4,
            "future_tolerance_ns":1000000000,"budget":100,"window_ns":1000000000,"sample_keep":16,"warmup":4},
 "series":{"1234":{"kind":"counter","min":0}},"clusters":{"1234":7,"1235":7}}
{"kind":"sample","series":"1234","event_ns":0,"arrival_ns":5000000,"seq":"1","value":42.0}
{"kind":"sample","series":"1234","event_ns":0,"arrival_ns":5000000,"seq":"1","value":42.0,"start_ns":-3600000000000,"class":2}
{"kind":"retire","series":"1234"}
{"kind":"tick","now_ns":20000000000}
{"kind":"flush"}
```

Per-series entries, and class entries under `"classes":{"<u32>":{...}}`, override only the fields they name. Sample fields `start_ns` and `class` are optional (default 0); `start_ns` is a JSON number like other times. `kind` is `gauge`, `counter` or `delta`. A `config` line later in the stream replaces the table from that point (cold-path publication; the version must increase). It may carry per-series `cold_flags` (int) and `cold_valid_until_ns`. The optional `clusters` map (hot-path.md section 2.2b, revision 7) maps series ids, written as decimal string keys like `series` keys, to template cluster ids, JSON integers in the `u32` range; a value outside it, or a key that is not a decimal u64, makes the line malformed. It is omitted when empty. Every series of a cluster is processed as its representative, the smallest series id of the cluster, and output records carry that id (an echoed `sample` record included).

## Output stream (`output.jsonl`)

One line per emitted record, in emission order.

```json
{"kind":"sample","series":"1234","event_ns":0,"arrival_ns":5000000,"seq":"1","value":42.0,"verdict":V}
{"kind":"run","series":"1234","value":42.0,"count":7,"first_ns":0,"last_ns":6000000,"verdict":V}
{"kind":"summary","series":"1234","count":900,"sum":1.5e4,"min":1.0,"max":99.0,"last":12.0,"first_ns":0,"last_ns":999000000,
 "sketch":{"zero":0,"negative":0,"nonfinite":0,"bins":[[33760,12],[33761,40]]},"verdict":V}
{"kind":"missing","series":"1234","deadline_ns":30005000000,"verdict":V}
```

where `V` is

```json
{"confidence":255,"action":"pass","flags":0,"suppressed":0,"lag_ms":5,"format_version":1,"rung":"pass","threshold_version":1}
```

`action` is one of `pass`, `annotate`, `dedup`, `summarise`, `sample`, `missing`; `rung` one of `pass`, `dedup`, `summarise`, `sample`. `run` records use action `dedup` (or `sample` for the held-suppressed run emitted by `flush`); `summary` records use `summarise`.

## Ground truth (`truth.jsonl`)

Written by the simulator.

```json
{"kind":"series","series":"1234","name":"payment.requests","zone":"a","component":"payment","signal":"metric","metric_kind":"counter","expected_interval_ns":1000000000}
{"kind":"edge","from":"api","to":"payment","relation":"calls"}
{"kind":"injection","id":7,"hazard":"missing","series":["1234"],"start_ns":60000000000,"end_ns":90000000000,"params":{}}
{"kind":"action","controller":"autoscaler","action":"scale_in","target":"payment.a","at_ns":120000000000}
```

Hazard names: `missing`, `zeroed`, `overflow`, `corrupt`, `out_of_order`, `too_rapid`, `infrequent`, `delayed`, `coordination`, `degradation`; control and model scenario hazards `conflicting_action`, `stale_runbook`, `wrong_bottleneck`, with `params.stpa` naming the STPA hazard (`control.conflicts`, `model.missing_updates`, `model.mismatch`). The control-action hazards (docs/spec/control-filter.md) are `not_provided`, `unsafe_action`, `action_too_early`, `action_too_late`, `wrong_sequence`, `stopped_too_soon`, `applied_too_long`, `control_coordination` and `control_degradation` (with `conflicting_action`, the ten); their `params` carry `stpa` (`control.unsafe`, `control.too_early`, ...), `kind` (the scenario kind, for example `unsafe_low_confidence`, which is scored as `unsafe_action`) and `target`. Every control and model injection carries `params.target` (`component.zone` or `zone.<zone>`), which the control score matches against verdicts. Injections with `params.derived = true` are consequences of another injection (for example a backlog burst after a delay) rather than scripted faults.

Further truth line kinds: `meta` (scenario, seed, duration; first line), `controller` (kind, version, runbook version, signals read, actions) and `log` (aggregated template lines with a count). `series` lines MAY carry `attrs` (agent, schema and unit versions).

## Control verdicts (`control.jsonl`)

Written by `plausibility-control` (`run`, `assess`, and the MCP proxy's `--log`): one line per tool call and per timer verdict, in time order. Fields and the flag bits are in docs/spec/control-filter.md; the types are `ControlVerdict` in `crates/plausibility-corpus/src/control.rs`.

```json
{"at_ns":300000000000,"controller":"ai_sre","action":"scale_out","target":"payment.a","source":"call","decision":"deny","flags":2,"hazards":["unsafe_action"],"reasons":["unsafe_action: amount 12 exceeds blast radius 3"],"min_confidence":255,"coherence":0.0,"controller_e_value":0.5,"receipt":{"sequence":4,"gate":"deny","e_value":0.0,"hash":"...","previous_hash":"..."}}
```

`control-score.json` beside it reports, per control hazard, injections, detected and time to detect, and the flagged and total verdicts on targets with no injection active.

## Model verdicts (`model.jsonl`)

Written by `plausibility-model` (`run`, `assess`): one line per controller call the control filter judged, per expected effect judged at its deadline (or dropped because a later action undid it), and per timer finding (missing inputs, plan revisions), in time order. Flags are eight bits, one per model hazard: `model_mismatch` (0), `model_missing_inputs` (1), `model_missing_updates` (2), `model_updates_too_rapid` (3), `model_updates_infrequent` (4), `model_updates_delayed` (5), `model_coordination` (6), `model_degradation` (7). Checks and fields are in docs/spec/model-filter.md; the type is `ModelVerdict` in `crates/plausibility-corpus/src/model.rs`.

```json
{"at_ns":1320000000000,"controller":"ai_sre","action":"scale_out","target":"fraud.b","source":"timer","flags":1,"hazards":["model_mismatch"],"reasons":["model_mismatch: expected api.latency_ms down 30 % within 120 s (Call), observed -0.6 % (energy 0.96)"],"expected":{"signal":"api.latency_ms","zone":"b","direction":"down","magnitude":0.3,"deadline_s":120.0,"origin":"call"},"achieved":0.0059,"prediction_error":0.98,"energy":0.96,"contradiction":0.96,"cusum":1.92}
```

Targets are `component.zone` or `zone.<zone>` as in `control.jsonl`, and `controller.<id>` for findings about a controller's plan (too rapid, infrequent). Model scenario injections use the hazard names above (`wrong_bottleneck` is scored as `model_mismatch`, `stale_runbook` as `model_missing_updates`) and carry `params.target`. A plan revision reaches the filters as a deployer `configure` action on `controller.<id>` with `params.revision` (the new prompt, runbook or configuration version). `model-score.json` beside `model.jsonl` reports, per model hazard, injections, detected and time to detect, and the flagged and total verdicts on targets with no injection active.

## Hot-path overhead (`latency.jsonl`)

Written by `plausibility-cold run` beside `output.jsonl`: the wall-clock duration of every hot-path `observe()` call that produced it, as one histogram per 10 s of stream time that had samples. Buckets are eighth-octaves (bucket `i` holds durations `d` ns with `floor(8 log2 d) = i`, 0 ns counted as 1 ns), so quantiles read from them are within about 4.5 %; `count`, `sum_ns`, `min_ns` and `max_ns` are exact. `res_ns` is the clock's smallest step (41 ns on Apple silicon): readings below it are 0. The viewer adds up the windows up to its clock for the filter-health overhead (min, mean, p50, p99, p99.9, max). The type is `LatencyWindow` in `crates/plausibility-corpus/src/latency.rs`; `cold-stats.json` carries the whole run's summary as `hot_observe`.

```json
{"t_ns":20000000000,"count":391,"sum_ns":15069,"min_ns":0,"max_ns":209,"buckets":[[0,97],[42,61],[43,178],[51,46],[55,7],[59,1],[61,1]],"res_ns":41}
```

## Score report (`score.json`)

```json
{"scenario":"single-missing","seed":1,
 "hazards":{"missing":{"injections":4,"detected":4,"detection_rate":1.0,"ttd_ms_p50":3000,"ttd_ms_max":3100}},
 "false_positive":{"flagged_samples":0,"clean_samples":120000,"rate":0.0},
 "unchecked_samples":0}
```

## Corpus layout

`corpus/<scenario>-<seed>/` holds `input.jsonl`, `truth.jsonl` and `expected.jsonl` (the Lean model's output for `input.jsonl`).
