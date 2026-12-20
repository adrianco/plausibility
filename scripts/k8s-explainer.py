#!/usr/bin/env python3
"""Data for the Kubernetes simulator explainer (docs/kubernetes-explainer.html).

Runs each Kubernetes scenario at seed 1 through the simulator and every
filter layer (hot and cold paths, control filter, model filter), the same
commands as scripts/incidents.sh, and writes what the page draws to
docs/kubernetes-explainer/data.js: per zone, every 10 s, the nodes and pods
the cluster series report; node events; controller actions joined with the
control filter's verdicts; model verdicts on Karpenter's actions; the ground
truth injections and events.

    scripts/k8s-explainer.py            # build what is needed, then write data.js
    SKIP_BUILD=1 scripts/k8s-explainer.py
"""

import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "out", "k8s-explainer")
DEST = os.path.join(ROOT, "docs", "kubernetes-explainer", "data.js")
SEED = 1
SCENARIOS = [
    "karpenter-ice-clean",
    "karpenter-ice",
    "nodepool-limit",
    "karpenter-budget",
    "karpenter-churn",
    "hpa-karpenter-conflict",
    "spot-interruption",
    "k8s-metrics-stale",
    "zone-label-mismatch",
]
ZONES = ["a", "b", "c"]
CLUSTER = {
    "k8s.node.ready": "ready",
    "k8s.pods.pending": "pending",
    "k8s.node.requested_cpu": "req",
    "k8s.node.allocatable_cpu": "alloc",
    "k8s.node.cpu_usage": "usage",
}
STEP_S = 10


def run(*args):
    subprocess.run(args, cwd=ROOT, check=True, stdout=subprocess.DEVNULL)


def bin_(name):
    return os.path.join(ROOT, "target", "release", name)


def pipeline(name):
    d = os.path.join(OUT, name)
    os.makedirs(d, exist_ok=True)
    sc = os.path.join(ROOT, "scenarios", name + ".toml")
    run(bin_("plausibility-sim"), "run", "--scenario", sc, "--seed", str(SEED), "--out", d)
    run(bin_("plausibility-cold"), "run", "--input", f"{d}/input.jsonl", "--truth", f"{d}/truth.jsonl", "--out", d)
    for layer in ("plausibility-control", "plausibility-model"):
        run(bin_(layer), "run", "--truth", f"{d}/truth.jsonl", "--output", f"{d}/output.jsonl",
            "--contracts", "contracts/sim", "--out", d)
    return d


def jsonl(path):
    with open(path) as f:
        for line in f:
            if line.strip():
                yield json.loads(line)


def secs(ns):
    return round(ns / 1e9, 1)


def scenario_toml(name):
    import tomllib
    with open(os.path.join(ROOT, "scenarios", name + ".toml"), "rb") as f:
        return tomllib.load(f)


def extract(name, d):
    sc = scenario_toml(name)
    cl = sc.get("cluster", {})
    meta = {}
    series = {}
    watch = {}
    nodes, actions, injections, events, pending = [], [], [], [], []
    for r in jsonl(f"{d}/truth.jsonl"):
        k = r["kind"]
        if k == "meta":
            meta = {"duration_s": secs(r["duration_ns"])}
        elif k == "series":
            series[r["series"]] = (r["name"], r["zone"])
            key = CLUSTER.get(r["name"])
            if key:
                watch[r["series"]] = (key, r["zone"])
            elif r["name"] == "payment.k8s.cpu_pct":
                watch[r["series"]] = ("hpa_cpu", r["zone"])
            elif r["name"] == "payment.latency_ms":
                watch[r["series"]] = ("latency", r["zone"])
        elif k == "node":
            nodes.append({"t": secs(r["at_ns"]), "node": r["node"], "zone": r["zone"],
                          "event": r["event"], "params": r.get("params") or {}})
        elif k == "action":
            actions.append({"t": secs(r["at_ns"]), "controller": r["controller"], "action": r["action"],
                            "target": r["target"], "params": r.get("params") or {}})
        elif k == "injection":
            p = r.get("params") or {}
            injections.append({"hazard": r["hazard"], "start": secs(r["start_ns"]), "end": secs(r["end_ns"]),
                               "target": p.get("target"), "cause": p.get("cause"),
                               "series": [series.get(s, ("?", "?"))[0] + "." + series.get(s, ("?", "?"))[1]
                                          for s in r["series"]][:3]})
        elif k == "event":
            events.append({"event": r["event"], "start": secs(r["start_ns"]), "end": secs(r["end_ns"]),
                           "params": r.get("params") or {}})
        elif k == "pod_pending":
            pending.append([secs(r["at_ns"]), r["zone"], r["count"]])

    # Cluster gauges every 10 s, as a scrape sees them: the last value at or
    # before each step.
    dur = int(meta["duration_s"])
    steps = list(range(0, dur + 1, STEP_S))
    last = {}
    grid = {z: {key: [None] * len(steps) for key in set(v[0] for v in watch.values())} for z in ZONES}
    conf = {z: [None] * len(steps) for z in ZONES}  # HPA reading's confidence
    flags = {z: [0] * len(steps) for z in ZONES}
    out = f"{d}/output.jsonl"
    for r in jsonl(out):
        if r.get("kind") != "sample":
            continue
        w = watch.get(r["series"])
        if not w:
            continue
        key, z = w
        t = r["event_ns"] / 1e9
        i = min(len(steps) - 1, int(t // STEP_S))
        v = r.get("value")
        if v is None:
            continue
        grid[z][key][i] = round(v, 3)
        if key == "hpa_cpu":
            vd = r.get("verdict") or {}
            c = vd.get("confidence")
            if c is not None:
                conf[z][i] = c if conf[z][i] is None else min(conf[z][i], c)
            flags[z][i] |= vd.get("flags", 0)
    for z in ZONES:
        for key, col in grid[z].items():
            prev = None
            for i, v in enumerate(col):
                if v is None:
                    col[i] = prev
                else:
                    prev = v
        prev = None
        for i, v in enumerate(conf[z]):
            if v is None:
                conf[z][i] = prev
            else:
                prev = v

    # Control verdicts joined to actions.
    verdicts = {}
    alerts = []  # verdicts on an action expected and not taken (source timer)
    for r in jsonl(f"{d}/control.jsonl"):
        if r.get("source") == "timer":
            if r.get("hazards"):
                alerts.append({"t": secs(r["at_ns"]), "controller": r["controller"], "action": r["action"],
                               "target": r["target"], "decision": r.get("decision"),
                               "hazards": r["hazards"], "reasons": r.get("reasons") or []})
            continue
        verdicts[(secs(r["at_ns"]), r["controller"], r["action"], r["target"])] = r
    for a in actions:
        v = verdicts.get((a["t"], a["controller"], a["action"], a["target"]))
        if v:
            a["decision"] = v.get("decision")
            a["hazards"] = v.get("hazards") or []
            a["reasons"] = v.get("reasons") or []
            a["confidence"] = v.get("min_confidence")
    model = []
    for r in jsonl(f"{d}/model.jsonl"):
        if r.get("controller") != "karpenter" and not r.get("hazards"):
            continue
        model.append({"t": secs(r["at_ns"]), "controller": r["controller"], "action": r["action"],
                      "target": r["target"], "hazards": r.get("hazards") or [],
                      "expected": r.get("expected"), "achieved": r.get("achieved"),
                      "reasons": r.get("reasons") or []})
    scores = {}
    for layer, fn in (("control", "control-score.json"), ("model", "model-score.json"), ("sensor", "score.json")):
        try:
            with open(f"{d}/{fn}") as f:
                s = json.load(f)
            scores[layer] = {
                "hazards": {h: [v["detected"], v["injections"], v.get("ttd_ms_max")] for h, v in s.get("hazards", {}).items()},
                "clean": [s.get("flagged_clean", s.get("false_positive", {}).get("flagged_samples")),
                          s.get("clean_verdicts", s.get("false_positive", {}).get("clean_samples"))],
            }
        except FileNotFoundError:
            pass
    return {
        "name": name,
        "description": sc.get("description", ""),
        "cluster": {"node_cpu": cl.get("node_cpu", 4.0), "pod_cpu": cl.get("pod_cpu", 0.5),
                    "nodes_per_zone": cl.get("nodes_per_zone", 3), "hpa_reads": cl.get("hpa_reads", "model"),
                    "karpenter": cl.get("karpenter", {})},
        # The nodes the cluster starts with (no create event): ids 1 up, zone
        # by zone, as Cluster::new adds them.
        "initial_nodes": [f"node-{z}-{zi * cl.get('nodes_per_zone', 3) + k + 1:03d}"
                          for zi, z in enumerate(ZONES) for k in range(cl.get("nodes_per_zone", 3))],
        "faults": sc.get("fault", []),
        "controls": sc.get("control", []),
        "duration_s": dur,
        "step_s": STEP_S,
        "grid": grid,
        "hpa_conf": conf,
        "hpa_flags": flags,
        "pending": pending,
        "nodes": nodes,
        "actions": [a for a in actions if a["controller"] in ("karpenter", "autoscaler", "chaos")],
        "alerts": alerts,
        "model": model,
        "injections": injections,
        "events": events,
        "scores": scores,
    }


def main():
    if not os.environ.get("SKIP_BUILD"):
        subprocess.run(["cargo", "build", "-q", "--release", "-p", "plausibility-sim", "-p", "plausibility-memory",
                        "-p", "plausibility-control", "-p", "plausibility-model"], cwd=ROOT, check=True)
    data = {"seed": SEED, "scenarios": {}}
    for n in sys.argv[1:] or SCENARIOS:
        print(n, file=sys.stderr)
        data["scenarios"][n] = extract(n, pipeline(n))
    with open(os.path.join(ROOT, "contracts", "examples", "nodepool-sim.yaml")) as f:
        data["nodepool_yaml"] = f.read()
    with open(os.path.join(ROOT, "contracts", "sim", "karpenter.json")) as f:
        data["contract"] = json.load(f)
    os.makedirs(os.path.dirname(DEST), exist_ok=True)
    with open(DEST, "w") as f:
        f.write("// Generated by scripts/k8s-explainer.py from seed-1 runs of the simulator and every\n")
        f.write("// filter layer. Do not edit.\n")
        f.write("window.K8S = ")
        json.dump(data, f, separators=(",", ":"))
        f.write(";\n")
    print(f"wrote {DEST}: {os.path.getsize(DEST) / 1024:.0f} KiB", file=sys.stderr)


if __name__ == "__main__":
    main()
