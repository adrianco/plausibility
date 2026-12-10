package core

import (
	"math"
	"slices"
	"testing"
	"time"
)

// mixedTraffic is a pre-generated stream over nSeries series: each series
// reports about once a second (so some gaps exceed the 3 s staleness deadline
// and fire Missing), and 7% of the traffic goes to 52 hot series that climb
// the ladder to dedup, summarise and sample. Values include repeats, NaN and
// out-of-range values; a few samples are out of order or delayed.
func mixedTraffic(nSeries, nSamples int) []Sample {
	g := rng(0x243f6a8885a308d3)
	out := make([]Sample, nSamples)
	step := int64(1e9) / int64(nSeries) // whole population once per second
	clock := int64(0)
	seqs := make([]uint64, nSeries)
	for i := range out {
		clock += step
		var id uint64
		switch r := g.n(100); {
		case r < 4:
			id = g.n(4) // ~1000/s each: sample rung
		case r < 6:
			id = 4 + g.n(16) // ~125/s each: summarise
		case r < 7:
			id = 20 + g.n(32) // ~30/s each: dedup
		default:
			id = g.n(uint64(nSeries))
		}
		seqs[id]++
		v := float64(g.n(50))
		switch g.n(50) {
		case 0:
			v = math.NaN()
		case 1:
			v = 1e9
		}
		ev := clock - int64(g.n(20))*ms
		if g.n(200) == 0 {
			ev -= 5000 * ms // delayed or out of order
		}
		out[i] = Sample{Series: id*0x9e3779b97f4a7c15 + 1, EventNs: ev, ArrivalNs: clock, Seq: seqs[id], Value: v}
	}
	return out
}

func benchTable(nSeries int) *Table {
	spec := DefaultTableSpec(1)
	spec.MaxSeries = uint64(nSeries)
	spec.Default.Config.ExpectedIntervalNs = 1000 * ms
	spec.Default.Config.Min, spec.Default.Config.Max = 0, 1e6
	spec.Default.Config.MaxStep = 40
	spec.Default.Config.Budget = 20
	return MustTable(spec)
}

// BenchmarkObserve100k measures Observe at 100k active series with mixed
// traffic. ns/op is per sample. It also reports the mean and p99 of the
// per-sample time measured over batches of 64 samples.
func BenchmarkObserve100k(b *testing.B) {
	const nSeries = 100_000
	const batch = 64
	samples := mixedTraffic(nSeries, 1<<21)
	span := samples[len(samples)-1].ArrivalNs + 1
	f := NewFilterWithCapacity(benchTable(nSeries), nSeries)
	var sink CountingSink
	// Warm up: every series created, pools sized.
	for i := range samples {
		f.Observe(&samples[i], &sink)
	}
	off := span
	var buf [batch]Sample
	lat := make([]float64, 0, b.N/batch+1)
	k := 0
	b.ReportAllocs()
	b.ResetTimer()
	for done := 0; done < b.N; done += batch {
		n := min(batch, b.N-done)
		for j := 0; j < n; j++ {
			if k == len(samples) {
				k = 0
				off += span
			}
			buf[j] = samples[k]
			buf[j].ArrivalNs += off
			buf[j].EventNs += off
			k++
		}
		t0 := time.Now()
		for j := 0; j < n; j++ {
			f.Observe(&buf[j], &sink)
		}
		lat = append(lat, float64(time.Since(t0).Nanoseconds())/float64(n))
	}
	b.StopTimer()
	if len(lat) > 0 {
		var sum float64
		for _, x := range lat {
			sum += x
		}
		slices.Sort(lat)
		b.ReportMetric(sum/float64(len(lat)), "mean-ns/sample")
		b.ReportMetric(lat[min(len(lat)-1, len(lat)*99/100)], "p99-ns/sample")
		b.ReportMetric(float64(f.Stats().SeriesCount), "series")
	}
}

// BenchmarkObservePlain is BenchmarkObserve100k without batch timing.
func BenchmarkObservePlain100k(b *testing.B) {
	const nSeries = 100_000
	samples := mixedTraffic(nSeries, 1<<21)
	span := samples[len(samples)-1].ArrivalNs + 1
	f := NewFilterWithCapacity(benchTable(nSeries), nSeries)
	var sink CountingSink
	for i := range samples {
		f.Observe(&samples[i], &sink)
	}
	off := span
	k := 0
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if k == len(samples) {
			k = 0
			off += span
		}
		s := samples[k]
		s.ArrivalNs += off
		s.EventNs += off
		k++
		f.Observe(&s, &sink)
	}
}

func TestBenchTrafficAllocs(t *testing.T) {
	if testing.Short() {
		t.Skip()
	}
	const nSeries = 100_000
	samples := mixedTraffic(nSeries, 1<<20)
	f := NewFilterWithCapacity(benchTable(nSeries), nSeries)
	acts := map[Action]int{}
	for i := range samples {
		f.Observe(&samples[i], SinkFunc(func(r *Record) { acts[r.Verdict.Action]++ }))
	}
	t.Logf("actions over 1M samples: %v", acts)
	span := samples[len(samples)-1].ArrivalNs + 1
	var sink CountingSink
	k := 0
	n := testing.AllocsPerRun(10, func() {
		for j := 0; j < 50_000; j++ {
			s := samples[k%len(samples)]
			s.ArrivalNs += span * int64(1+k/len(samples))
			s.EventNs += span * int64(1+k/len(samples))
			k++
			f.Observe(&s, &sink)
		}
		f.Tick(f.Stats().NowNs+1, &sink)
	})
	if n != 0 {
		t.Fatalf("allocs = %v", n)
	}
}
