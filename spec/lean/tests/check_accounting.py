#!/usr/bin/env python3
"""Runtime check of hot-path.md section 4: for each effective series, the sum over emitted
sample/run/summary records of 1 + suppressed equals the samples received (input must end with
flush). Revision 7: a sample counts for its effective series, the smallest series id in its
cluster in the table in force when it arrives (tables are assumed valid; a table is installed
when its version increases)."""
import json, sys
from collections import Counter
inp, out = sys.argv[1], sys.argv[2]
recv, acct = Counter(), Counter()
version, rep = None, {}
for line in open(inp):
    e = json.loads(line)
    if e["kind"] == "config":
        if version is None or e["threshold_version"] > version:
            version = e["threshold_version"]
            cl = {int(k): v for k, v in e.get("clusters", {}).items()}
            rep = {s: min(t for t, c2 in cl.items() if c2 == c) for s, c in cl.items()}
    elif e["kind"] == "sample":
        s = int(e["series"])
        recv[str(rep.get(s, s))] += 1
for line in open(out):
    r = json.loads(line)
    if r["kind"] != "missing": acct[r["series"]] += 1 + r["verdict"]["suppressed"]
bad = {s: (recv[s], acct[s]) for s in set(recv) | set(acct) if recv[s] != acct[s]}
print(f"check_accounting: {len(recv)} series, {sum(recv.values())} samples, {len(bad)} mismatches")
sys.exit(1 if bad else 0)
