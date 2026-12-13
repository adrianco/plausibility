#!/usr/bin/env python3
"""Generate a pseudo-random input.jsonl for throughput and self-consistency checks
(including template clusters, hot-path.md revision 7).
usage: gen_stream.py N_SAMPLES N_SERIES SEED"""
import random, sys
n, nser, seed = int(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
rng = random.Random(seed)
def table(version, clusters):
    cl = ',"clusters":{%s}' % ','.join('"%d":%d' % kv for kv in sorted(clusters.items())) if clusters else ''
    return ('{"kind":"config","threshold_version":%d,"max_series":%d,"global_budget":%d,"cold_enabled":false,'
            '"default":{"expected_interval_ns":1000000000,"budget":%d,"sample_keep":4,"warmup":4,"max_step":1000},'
            '"series":{"7":{"kind":"counter","min":0},"8":{"cold_flags":2,"cold_valid_until_ns":5000000000}},'
            '"classes":{"1":{"kind":"counter","min":0},"2":{"budget":3}}%s}'
            % (version, nser - nser // 10, n // 50, 20, cl))
print(table(1, {}))
# revision 7: tables with template clusters part-way through (members joining, a smaller
# representative joining, a cluster shrinking), over the burst series 0 to 2 and a few others
cluster_tables = {n // 3: (2, {1: 5, 2: 5, 9: 5, 12: 6, 13: 6}),
                  n // 2: (3, {0: 5, 1: 5, 2: 5, 9: 5, 12: 6, 13: 6, 11: 6}),
                  (3 * n) // 4: (4, {2: 5, 9: 5, 13: 6})}
now = 0
seqs = {}
vals = {}
for i in range(n):
    if i in cluster_tables:
        print(table(*cluster_tables[i]))
    now += rng.choice([0, 1000, 100000, 1000000, 5000000])
    if rng.random() < 0.001:
        print('{"kind":"tick","now_ns":%d}' % (now + rng.randrange(10**10)))
        continue
    if rng.random() < 0.002:
        print('{"kind":"retire","series":"%d"}' % rng.randrange(nser))
        continue
    burst = rng.random() < 0.3
    s = rng.randrange(3) if burst else rng.randrange(nser)
    seqs[s] = seqs.get(s, 0) + 1
    seq = seqs[s] if rng.random() > 0.01 else rng.randrange(1, seqs[s] + 1)
    v = vals.get(s, rng.uniform(0, 100))
    r = rng.random()
    if r < 0.002: val = '"NaN"'
    elif r < 0.003: val = '"+Inf"'
    elif r < 0.004: val = '"-Inf"'
    elif r < 0.5 and burst: val = repr(v)
    else:
        v = v + rng.choice([0.0, 0.5, -0.5, 2000.0, rng.uniform(-3, 3)])
        vals[s] = v
        val = repr(v)
    lag = rng.choice([0, 1000000, 3000000000]) if rng.random() < 0.05 else rng.randrange(1000000)
    extra = ''
    if rng.random() < 0.2:
        extra = ',"start_ns":%d,"class":%d' % (rng.choice([0, 1000, 2000, 3000]), rng.randrange(3))
    print('{"kind":"sample","series":"%d","event_ns":%d,"arrival_ns":%d,"seq":"%d","value":%s%s}'
          % (s, now - lag, now, seq, val, extra))
print('{"kind":"flush"}')
