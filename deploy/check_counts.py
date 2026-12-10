#!/usr/bin/env python3
"""Compare what Prometheus holds after a simulator playback through the
Collector with the reference filter output and the simulator's scoreboard.

  check_counts.py truncate INPUT OUT      input.jsonl up to its last sample
  check_counts.py compare --prom URL --expected OUTPUT.jsonl --score SCORE.json
                          --samples N [--name SCENARIO]

compare checks, failing (exit 1) on any disagreement:
  1. samples judged (processor telemetry) == samples played;
  2. for every verdict flag, flagged samples (telemetry, a record counting
     1 + suppressed, a Missing record one) == the reference output's count;
  3. for every hot-path hazard on the scoreboard, detected injections imply
     flagged samples in Prometheus, and no flagged samples for a hazard that
     the scoreboard says was not injected beyond the reference's count;
  4. the verdict attributes reached Prometheus: every hazard flag in the
     reference appears on some exported series' plausibility_flags label,
     and every exported series has a plausibility_confidence label.
"""
import json
import sys
import urllib.parse
import urllib.request

FLAGS = ["missing", "zeroed", "overflow", "corrupt", "out_of_order", "too_rapid",
         "infrequent", "delayed", "coordination", "degradation", "unchecked", "summarised"]


def truncate(src, dst):
    lines = open(src).read().splitlines()
    last = max(i for i, l in enumerate(lines) if l.startswith('{"kind":"sample"'))
    with open(dst, "w") as f:
        f.write("\n".join(lines[: last + 1]) + "\n")


def query(prom, q):
    url = prom + "/api/v1/query?" + urllib.parse.urlencode({"query": q})
    with urllib.request.urlopen(url, timeout=10) as r:
        body = json.load(r)
    if body.get("status") != "success":
        raise SystemExit(f"query {q}: {body}")
    return body["data"]["result"]


def expected_counts(path):
    flagged = [0] * len(FLAGS)
    samples = 0
    for line in open(path):
        r = json.loads(line)
        v = r["verdict"]
        n = 0 if r["kind"] == "missing" else 1 + int(v["suppressed"])
        samples += n
        for b in range(len(FLAGS)):
            if v["flags"] & (1 << b):
                flagged[b] += max(n, 1)
    return samples, flagged


def compare(args):
    a = dict(zip(args[::2], args[1::2]))
    prom, name = a["--prom"], a.get("--name", "")
    played = int(a["--samples"])
    exp_samples, exp = expected_counts(a["--expected"])
    score = json.load(open(a["--score"]))
    errors = []

    got_samples = sum(int(float(r["value"][1])) for r in
                      query(prom, 'otelcol_processor_plausibility_samples{signal="metrics"}'))
    got = {r["metric"]["flag"]: int(float(r["value"][1])) for r in
           query(prom, 'sum by (flag) (otelcol_processor_plausibility_flagged_samples{signal="metrics"})')}
    if got_samples != played or exp_samples != played:
        errors.append(f"samples: played {played}, Prometheus {got_samples}, reference {exp_samples}")

    print(f"{name}: samples played {played}, judged {got_samples} (Prometheus), {exp_samples} (reference)")
    print(f"  {'flag':<13}{'Prometheus':>11}{'reference':>11}{'injections':>11}{'detected':>9}")
    hazards = score.get("hazards", {})
    for b, f in enumerate(FLAGS):
        g, e = got.get(f, 0), exp[b]
        h = hazards.get(f, {})
        inj, det = h.get("injections", ""), h.get("detected", "")
        if g or e or h:
            print(f"  {f:<13}{g:>11}{e:>11}{inj!s:>11}{det!s:>9}")
        if g != e:
            errors.append(f"{f}: Prometheus {g} != reference {e}")
        if h.get("path") == "hot" and h.get("detected", 0) > 0 and g == 0:
            errors.append(f"{f}: scoreboard detected {h['detected']} injections, Prometheus has no flagged samples")
    fp = score.get("false_positive", {})
    print(f"  scoreboard false positives: {fp.get('flagged_samples')} of {fp.get('clean_samples')} clean samples")

    # Verdict attributes on the exported series.
    labels = query(prom, 'count by (plausibility_flags) ({job="plausibility",plausibility_flags!=""})')
    seen = 0
    for r in labels:
        seen |= int(r["metric"]["plausibility_flags"])
    no_conf = query(prom, 'count({job="plausibility",plausibility_flags!="",plausibility_confidence=""})')
    if no_conf:
        errors.append(f"exported series without plausibility_confidence: {no_conf[0]['value'][1]}")
    conf = query(prom, 'count by (plausibility_confidence) ({job="plausibility",plausibility_confidence!=""})')
    print("  exported series by confidence: " +
          ", ".join(f"{r['metric']['plausibility_confidence']}:{r['value'][1]}"
                    for r in sorted(conf, key=lambda r: int(r["metric"]["plausibility_confidence"]))))
    for b in range(10):
        # A Missing record is a plausibility_missing gauge; other flags ride on points.
        if exp[b] and not seen & (1 << b):
            errors.append(f"{FLAGS[b]}: no exported series with that bit in plausibility_flags")
    for e in errors:
        print("  DISAGREE: " + e)
    print(f"  {name}: {'FAIL' if errors else 'PASS'}")
    return 1 if errors else 0


if __name__ == "__main__":
    if sys.argv[1] == "truncate":
        truncate(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "compare":
        sys.exit(compare(sys.argv[2:]))
    else:
        raise SystemExit(__doc__)
