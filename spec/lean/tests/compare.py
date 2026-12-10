#!/usr/bin/env python3
"""Compare two output.jsonl files record by record, parsing JSON and comparing f64 fields by
bit pattern (all NaNs equal), as formats.md specifies for conformance."""
import json, math, struct, sys
F64 = {"value", "sum", "min", "max", "last"}
def f64(x):
    if isinstance(x, str):
        x = {"NaN": math.nan, "+Inf": math.inf, "-Inf": -math.inf}[x]
    x = float(x)
    return "nan" if math.isnan(x) else struct.pack('<d', x)
def norm(o):
    return {k: (f64(v) if k in F64 else norm(v) if isinstance(v, dict) else v) for k, v in o.items()}
a = [norm(json.loads(l)) for l in open(sys.argv[1]) if l.strip()]
b = [norm(json.loads(l)) for l in open(sys.argv[2]) if l.strip()]
for i, (x, y) in enumerate(zip(a, b)):
    if x != y:
        print(f"record {i+1} differs:\n  got      {x}\n  expected {y}"); sys.exit(1)
if len(a) != len(b):
    print(f"record count differs: got {len(a)}, expected {len(b)}"); sys.exit(1)
