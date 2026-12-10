#!/usr/bin/env python3
"""Check the Lean executable's decimal -> binary64 conversion against Python's float(),
which is correctly rounded, on hard cases and random decimals; and that every formatted
output parses back to the same bits."""
import random, struct, subprocess, sys

BIN = sys.argv[1] if len(sys.argv) > 1 else ".lake/build/bin/plausibility-lean"
hard = """0 -0.0 0.0 1 -1 0.1 0.2 0.3 1e23 8.98846567431158e307 1.7976931348623157e308
1.7976931348623158e308 1.7976931348623159e308 1e309 2.2250738585072011e-308
2.2250738585072012e-308 2.2250738585072014e-308 4.9406564584124654e-324 5e-324
2.4703282292062327e-324 2.4703282292062328e-324 2.4703282292062327208828439643411068618252990130716238221279284125033775364e-324
9007199254740993 9007199254740995 9007199254740992.5 4.35679828e-322 1e-400 1e400
0.500000000000000166533453693773481063544750213623046875 3.0517578125e-05
7.2057594037927933e16 123456789012345678901234567890e-10 1.00000000000000011102230246251565404236316680908203125
1.00000000000000011102230246251565404236316680908203124 1.00000000000000011102230246251565404236316680908203126
42.0 1.5e4 -12.75 100 1E2 1e+2 0.000001 1e-7 179769313486231580793728971405303415079934132710037826936173778980444968292764750946649017977587207096330286416692887910946555547851940402630657488671505820681908902000708383676273854845817711531764475730270069855571366959622842914819860834936475292719074168444365510704342711559699508093042880177904174497791e-0""".split()
rng = random.Random(1)
cases = list(hard)
for _ in range(20000):
    kind = rng.randrange(4)
    if kind == 0:
        cases.append(repr(struct.unpack('<d', struct.pack('<Q', rng.getrandbits(63)))[0]))
    elif kind == 1:
        d = rng.randrange(1, 20)
        cases.append(f"{rng.randrange(10**d)}e{rng.randrange(-340, 320)}")
    elif kind == 2:
        cases.append(f"{rng.randrange(10**rng.randrange(1,25))}.{rng.randrange(10**rng.randrange(1,25))}")
    else:
        cases.append(f"{rng.uniform(-1e6,1e6):.{rng.randrange(1,20)}g}")
cases = [c for c in cases if 'inf' not in c and 'nan' not in c]
inp = "\n".join(cases) + "\n"
out = subprocess.run([BIN, "--parse-floats"], input=inp, capture_output=True, text=True, check=True).stdout.split("\n")
bad = 0
for c, line in zip(cases, out):
    parts = line.split(" ")
    want = struct.unpack('<Q', struct.pack('<d', float(c)))[0]
    got = int(parts[1], 16)
    fmt = parts[2]
    back = fmt.strip('"')
    back = {"NaN": "nan", "+Inf": "inf", "-Inf": "-inf"}.get(back, back)
    back_bits = struct.unpack('<Q', struct.pack('<d', float(back)))[0]
    if got != want or back_bits != want:
        bad += 1
        if bad < 20:
            print(f"MISMATCH {c}: lean {got:016x} python {want:016x} formatted {fmt}")
print(f"float_check: {len(cases)} cases, {bad} mismatches")
sys.exit(1 if bad else 0)
