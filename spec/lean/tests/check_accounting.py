#!/usr/bin/env python3
"""Runtime check of hot-path.md section 4: for each series, the sum over emitted sample/run/
summary records of 1 + suppressed equals the samples received (input must end with flush)."""
import json, sys
from collections import Counter
inp, out = sys.argv[1], sys.argv[2]
recv, acct = Counter(), Counter()
for line in open(inp):
    e = json.loads(line)
    if e["kind"] == "sample": recv[e["series"]] += 1
for line in open(out):
    r = json.loads(line)
    if r["kind"] != "missing": acct[r["series"]] += 1 + r["verdict"]["suppressed"]
bad = {s: (recv[s], acct[s]) for s in set(recv) | set(acct) if recv[s] != acct[s]}
print(f"check_accounting: {len(recv)} series, {sum(recv.values())} samples, {len(bad)} mismatches")
sys.exit(1 if bad else 0)
