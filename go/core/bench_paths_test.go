package core

// Benchmarks and allocation checks for the paths other than steady observe
// (ACCEPTANCE.md criterion 11), at 100 000 active series, like the Rust
// benches and alloc test in crates/plausibility-core: staleness (Tick firing
// Missing), flush, the cardinality-cap path, and retire with re-creation
// (series churn, revision 6). Each benchmark reports ns/op per record or
// sample, and the mean and p99 over batches of 64 operations.

import (
	"runtime"
	"slices"
	"testing"
	"time"
)

const benchSeries = 100_000

// batchTimer collects per-operation times over batches of operations.
type batchTimer struct {
	lat []float64
	t0  time.Time
}

func (bt *batchTimer) start() { bt.t0 = time.Now() }
func (bt *batchTimer) stop(n int) {
	if n > 0 {
		bt.lat = append(bt.lat, float64(time.Since(bt.t0).Nanoseconds())/float64(n))
	}
}

func (bt *batchTimer) report(b *testing.B, unit string) {
	if len(bt.lat) == 0 {
		return
	}
	var sum float64
	for _, x := range bt.lat {
		sum += x
	}
	slices.Sort(bt.lat)
	b.ReportMetric(sum/float64(len(bt.lat)), "mean-ns/"+unit)
	b.ReportMetric(bt.lat[min(len(bt.lat)-1, len(bt.lat)*99/100)], "p99-ns/"+unit)
}

// steadyFilter returns a filter with benchSeries series, each observed once
// at arrival times spread evenly over one second from start; it returns the
// series ids and the time after the last arrival.
func steadyFilter(tb testing.TB, start int64) (*Filter, []uint64, int64) {
	tb.Helper()
	f := NewFilterWithCapacity(benchTable(benchSeries), benchSeries)
	ids := make([]uint64, benchSeries)
	for i := range ids {
		ids[i] = uint64(i)*0x9e3779b97f4a7c15 + 1
	}
	return f, ids, observeRound(f, ids, start, 1, &CountingSink{})
}

// observeRound observes every series once, 10 µs apart, with value v.
func observeRound(f *Filter, ids []uint64, t int64, v float64, sink Sink) int64 {
	step := int64(1e9) / int64(len(ids))
	var s Sample
	for _, id := range ids {
		t += step
		s = Sample{Series: id, EventNs: t, ArrivalNs: t, Value: v}
		f.Observe(&s, sink)
	}
	return t
}

// BenchmarkStaleness100k: Tick advancing through the deadlines of 100k
// series (default stale deadline 3 x 1 s), each tick firing about one
// Missing record. ns/op is per Missing record. Re-arming the series (one
// observe each) is untimed.
func BenchmarkStaleness100k(b *testing.B) {
	f, ids, t := steadyFilter(b, 0)
	var sink CountingSink
	const batch = 64
	step := int64(1e9) / benchSeries
	var bt batchTimer
	b.ReportAllocs()
	b.ResetTimer()
	fired := 0
	for fired < b.N {
		// Deadlines are 3 s after each series' last arrival, which lie in
		// (t-1s, t]: tick from t+2s to t+3s in steps of one series.
		now := t + 2e9
		end := t + 3e9 + step
		for now < end && fired < b.N {
			before := sink.Records
			bt.start()
			for j := 0; j < batch; j++ {
				now += step
				f.Tick(now, &sink)
			}
			n := int(sink.Records - before)
			bt.stop(n)
			fired += n
		}
		b.StopTimer()
		t = observeRound(f, ids, now, 1, &sink) // re-arm (each sample also carries MISSING)
		b.StartTimer()
	}
	b.StopTimer()
	bt.report(b, "missing")
}

// BenchmarkFlush100k: Flush with a pending run on every one of 100k series
// (each over its budget of 20 in the window, at rung dedup). ns/op is per
// flushed record. Building the pending runs is untimed.
func BenchmarkFlush100k(b *testing.B) {
	f, ids, t := steadyFilter(b, 0)
	var sink CountingSink
	var bt batchTimer
	b.ReportAllocs()
	b.ResetTimer()
	flushed := 0
	for flushed < b.N {
		b.StopTimer()
		// 22 identical samples per series in one window: budget 20 exceeded,
		// so the tail is folded into a pending dedup run.
		t = (t/1e9 + 1) * 1e9
		for _, id := range ids {
			for k := 0; k < 22; k++ {
				t += 400
				s := Sample{Series: id, EventNs: t, ArrivalNs: t, Value: 7}
				f.Observe(&s, &sink)
			}
		}
		before := sink.Records
		b.StartTimer()
		bt.start()
		f.Flush(&sink)
		n := int(sink.Records - before)
		bt.stop(n)
		flushed += n
		if n == 0 {
			b.Fatal("nothing to flush")
		}
	}
	b.StopTimer()
	bt.report(b, "record")
}

// BenchmarkCapPath100k: samples for new series while 100k series fill the
// table (max_series = 100k), each passed UNCHECKED (ADR 7). ns/op is per sample.
func BenchmarkCapPath100k(b *testing.B) {
	f, _, t := steadyFilter(b, 0)
	var sink CountingSink
	const batch = 64
	var buf [batch]Sample
	var bt batchTimer
	id := uint64(1) << 63
	b.ReportAllocs()
	b.ResetTimer()
	for done := 0; done < b.N; done += batch {
		n := min(batch, b.N-done)
		for j := 0; j < n; j++ {
			t += 100
			id++
			buf[j] = Sample{Series: id, EventNs: t, ArrivalNs: t, Value: 1}
		}
		bt.start()
		for j := 0; j < n; j++ {
			f.Observe(&buf[j], &sink)
		}
		bt.stop(n)
	}
	b.StopTimer()
	if f.Stats().OverflowSeries < uint64(b.N) {
		b.Fatalf("cap path not taken: %d of %d", f.Stats().OverflowSeries, b.N)
	}
	bt.report(b, "sample")
}

// BenchmarkRetireChurn100k: retire a series and create a new one in its
// place (pod churn), keeping 100k series active. ns/op is per retire plus
// the first sample of the replacement.
func BenchmarkRetireChurn100k(b *testing.B) {
	f, ids, t := steadyFilter(b, 0)
	var sink CountingSink
	const batch = 64
	var bt batchTimer
	next := uint64(1) << 62
	k := 0
	b.ReportAllocs()
	b.ResetTimer()
	for done := 0; done < b.N; done += batch {
		n := min(batch, b.N-done)
		bt.start()
		for j := 0; j < n; j++ {
			f.Retire(ids[k], &sink)
			next++
			ids[k] = next
			t += 100
			s := Sample{Series: next, EventNs: t, ArrivalNs: t, Value: 1}
			f.Observe(&s, &sink)
			k = (k + 1) % len(ids)
		}
		bt.stop(n)
	}
	b.StopTimer()
	if c := f.Stats().SeriesCount; c != benchSeries {
		b.Fatalf("series %d", c)
	}
	bt.report(b, "retire+create")
}

// TestPathAllocs: testing.AllocsPerRun == 0 in steady state on every path
// at 100k series: staleness, flush, the cap path and retire churn (the
// observe path is TestBenchTrafficAllocs).
func TestPathAllocs(t *testing.T) {
	if testing.Short() {
		t.Skip()
	}
	var sink CountingSink
	check := func(name string, fn func()) {
		t.Helper()
		fn() // warm-up: grow any lazily sized buffers once
		if n := testing.AllocsPerRun(5, fn); n != 0 {
			t.Errorf("%s: allocs per run = %v", name, n)
		}
		// AllocsPerRun truncates the average; count exactly over 3 more runs.
		var m0, m1 runtime.MemStats
		runtime.ReadMemStats(&m0)
		for range 3 {
			fn()
		}
		runtime.ReadMemStats(&m1)
		if d := m1.Mallocs - m0.Mallocs; d != 0 {
			t.Errorf("%s: %d allocations in 3 runs", name, d)
		}
	}

	f, ids, now := steadyFilter(t, 0)
	check("staleness", func() {
		before := sink.Records
		f.Tick(now+4e9, &sink) // every series fires Missing
		if sink.Records-before != benchSeries {
			t.Fatalf("fired %d", sink.Records-before)
		}
		now = observeRound(f, ids, now+4e9, 1, &sink) // and re-arms
	})

	check("flush", func() {
		now = (now/1e9 + 1) * 1e9
		for _, id := range ids {
			for k := 0; k < 22; k++ {
				now += 400
				s := Sample{Series: id, EventNs: now, ArrivalNs: now, Value: 7}
				f.Observe(&s, &sink)
			}
		}
		before := sink.Records
		f.Flush(&sink)
		if sink.Records-before < benchSeries {
			t.Fatalf("flushed %d", sink.Records-before)
		}
	})

	extra := uint64(1) << 63
	check("cap", func() {
		over := f.Stats().OverflowSeries
		for j := 0; j < 10_000; j++ {
			now += 100
			extra++
			s := Sample{Series: extra, EventNs: now, ArrivalNs: now, Value: 1}
			f.Observe(&s, &sink)
		}
		if f.Stats().OverflowSeries-over != 10_000 {
			t.Fatal("cap path not taken")
		}
	})

	churn := uint64(1) << 62
	k := 0
	check("retire churn", func() {
		// Retire and replace 50k series, then let the old staleness entries
		// surface: retired entries stay in the timer heap until they do.
		for j := 0; j < 50_000; j++ {
			f.Retire(ids[k], &sink)
			churn++
			ids[k] = churn
			now += 100
			s := Sample{Series: churn, EventNs: now, ArrivalNs: now, Value: 1}
			f.Observe(&s, &sink)
			k = (k + 1) % len(ids)
		}
		now = observeRound(f, ids, now, 1, &sink)
		f.Tick(now+4e9, &sink)
		now = observeRound(f, ids, now+4e9, 1, &sink)
		if f.Stats().SeriesCount != benchSeries {
			t.Fatalf("series %d", f.Stats().SeriesCount)
		}
	})

	// Churn faster than staleness entries surface: 100k retire-and-replace
	// within one stale deadline, so no retired entry leaves the heap by
	// firing. The heap must stay bounded and allocation-free.
	check("fast churn", func() {
		for j := 0; j < benchSeries; j++ {
			f.Retire(ids[k], &sink)
			churn++
			ids[k] = churn
			now += 100
			s := Sample{Series: churn, EventNs: now, ArrivalNs: now, Value: 1}
			f.Observe(&s, &sink)
			k = (k + 1) % len(ids)
		}
		if h := len(f.timers.heap); h > 2*benchSeries {
			t.Fatalf("timer heap %d entries for %d series", h, benchSeries)
		}
	})
}
