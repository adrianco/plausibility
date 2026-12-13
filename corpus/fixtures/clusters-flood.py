#!/usr/bin/env python3
"""Golden fixture `clusters-flood` (hot-path.md section 2.2b, revision 7): writes input.jsonl to
stdout. Deterministic (no randomness); scripts/golden.sh regenerates it and checks its hash.

Two components each log near-duplicate error templates on four series (zone a: 1001 to 1004,
zone b: 2001 to 2004), beside four ordinary gauges (1 to 4). Tables published part-way through:

  v1  0 s   no clusters: every log series is its own
  v2  10 s  clusters {1002, 1003, 1004} (representative 1002) and {2001, 2002} (2001): members
            join, and 1003 and 1004 hold state from before, retired on their next sample
  v3  20 s  1001 joins cluster 1: the representative changes to 1001, and 1002's state (a
            pending run or summary, held samples) is retired on its next sample
  v4  30 s  cluster 2 dissolved: 2002 is its own series again
  10 s to 30 s: a flood of near-duplicate error lines on zone a (three, then four series at
  50 lines/s each, one window of budget 10), so the representative climbs the spike ladder to the
  sample rung; zone b floods more gently. Then retire of a member (no state: nothing) and of the
  representative (flushes), zone b falls silent (Missing for its representative), and flush.
"""

MS = 1_000_000
S = 1_000 * MS

DEFAULT = ('"default":{"kind":"delta","min":0.0,"max":1000000.0,"max_step":"+Inf",'
           '"expected_interval_ns":1000000000,"stale_factor":3,"infrequent_factor":2,'
           '"lag_floor_ns":2000000000,"lag_factor":4,"future_tolerance_ns":1000000000,'
           '"budget":10,"window_ns":1000000000,"sample_keep":4,"warmup":4}')
GAUGES = '"series":{"1":{"kind":"gauge"},"2":{"kind":"gauge"},"3":{"kind":"gauge"},"4":{"kind":"gauge"}}'


def table(version, clusters):
    cl = ''
    if clusters:
        cl = ',"clusters":{%s}' % ','.join('"%d":%d' % kv for kv in sorted(clusters.items()))
    return ('{"kind":"config","threshold_version":%d,"max_series":64,"global_budget":4294967295,'
            '"cold_enabled":false,%s,%s%s}' % (version, DEFAULT, GAUGES, cl))


def sample(series, t, value, lag=5 * MS, seq=0):
    return ('{"kind":"sample","series":"%d","event_ns":%d,"arrival_ns":%d,"seq":"%d","value":%s}'
            % (series, t - lag, t, seq, value))


events = []  # (arrival_ns, order, line)
TABLES = {0: (1, {}),
          10 * S: (2, {1002: 1, 1003: 1, 1004: 1, 2001: 2, 2002: 2}),
          20 * S: (3, {1001: 1, 1002: 1, 1003: 1, 1004: 1, 2001: 2, 2002: 2}),
          30 * S: (4, {1001: 1, 1002: 1, 1003: 1, 1004: 1})}
ZONE_A = [1001, 1002, 1003, 1004]
ZONE_B = [2001, 2002, 2003, 2004]
seq = {}


def add(t, order, line):
    events.append((t, order, line))


for at, (v, cl) in TABLES.items():
    if at > 0:
        add(at, 0, table(v, cl))

for sec in range(0, 50):
    t0 = sec * S
    # Gauges: one sample a second, a slow ramp, with seq numbers.
    for k, g in enumerate([1, 2, 3, 4]):
        seq[g] = seq.get(g, 0) + 1
        add(t0 + (100 + k) * MS, 1, sample(g, t0 + (100 + k) * MS, '%.1f' % (10 * g + sec % 7),
                                          seq=seq[g]))
    # Log heartbeats (value 0) on every log series that is not flooding or silent.
    flood_a = 10 <= sec < 30
    flood_b = 12 <= sec < 28
    silent_b = sec >= 35
    for k, s in enumerate(ZONE_A):
        if not flood_a and sec < 45:
            add(t0 + (200 + k) * MS, 1, sample(s, t0 + (200 + k) * MS, '0.0'))
    for k, s in enumerate(ZONE_B):
        if not flood_b and not silent_b:
            add(t0 + (300 + k) * MS, 1, sample(s, t0 + (300 + k) * MS, '0.0'))
    if flood_a:
        # 50 lines a second on each flooding series, 1 ms apart across series; values are line
        # counts per batch, mostly 1, sometimes 2 or 3 (dedup runs break, summaries see values).
        members = ZONE_A[1:] if sec < 20 else ZONE_A
        for i in range(50):
            for j, s in enumerate(members):
                t = t0 + 400 * MS + i * 10 * MS + j * MS
                v = '1.0' if (i + j + sec) % 9 else ('2.0' if sec % 2 else '3.0')
                add(t, 1, sample(s, t, v))
    if flood_b:
        for i in range(6):
            for j, s in enumerate(ZONE_B[:3]):
                t = t0 + 450 * MS + i * 30 * MS + j * MS
                add(t, 1, sample(s, t, '1.0'))

# Retire a member that holds no state of its own, then the representative.
add(40 * S + 500 * MS, 1, '{"kind":"retire","series":"1003"}')
add(40 * S + 501 * MS, 1, '{"kind":"retire","series":"1001"}')
add(60 * S, 1, '{"kind":"tick","now_ns":%d}' % (60 * S))

print(table(*TABLES[0]))
for _, _, line in sorted(events, key=lambda e: (e[0], e[1])):
    print(line)
print('{"kind":"flush"}')
