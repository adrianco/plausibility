package core

import (
	"reflect"
	"testing"
)

// Compacting the timer heap (when full of superseded entries) must not
// change any output: a filter whose heap holds twice its capacity of 8
// series and one whose heap never fills produce identical records under
// churn (retire and re-create), table swaps that move deadlines earlier,
// and ticks.
func TestTimerCompactionPreservesOutput(t *testing.T) {
	compacted := 0
	for seed := uint64(1); seed <= 300; seed++ {
		g := rng(seed*0x9e3779b97f4a7c15 + 1)
		a := NewFilterWithCapacity(testTable(t, 3, 2), 8)
		b := NewFilterWithCapacity(testTable(t, 3, 2), 8)
		b.timers.heap = make([]timerEntry, 0, 1<<16)
		var ra, rb recSink
		now := int64(0)
		version := uint16(1)
		maxB := 0
		for op := 0; op < 400; op++ {
			switch r := g.n(100); {
			case r < 60:
				now += int64(g.n(20)) * ms
				s := Sample{Series: 1 + g.n(12), EventNs: now - int64(g.n(3))*ms, ArrivalNs: now, Value: float64(g.n(4))}
				a.Observe(&s, &ra)
				b.Observe(&s, &rb)
			case r < 90:
				id := 1 + g.n(12)
				a.Retire(id, &ra)
				b.Retire(id, &rb)
			case r < 93:
				now += int64(g.n(5000)) * ms
				a.Tick(now, &ra)
				b.Tick(now, &rb)
			default:
				version++
				spec := DefaultTableSpec(version)
				spec.Default.Config.Budget, spec.Default.Config.SampleKeep = 3, 2
				spec.Default.Config.ExpectedIntervalNs = int64(100+g.n(2000)) * ms
				if a.PublishSpec(spec) != nil || b.PublishSpec(spec) != nil {
					t.Fatal("publish")
				}
			}
			maxB = max(maxB, len(b.timers.heap))
			if len(a.timers.heap) > 16 || cap(a.timers.heap) != 16 {
				t.Fatalf("seed %d: heap len %d cap %d, want <= 16", seed, len(a.timers.heap), cap(a.timers.heap))
			}
		}
		a.Flush(&ra)
		b.Flush(&rb)
		if !reflect.DeepEqual(ra.recs, rb.recs) {
			t.Fatalf("seed %d: outputs differ (%d vs %d records)", seed, len(ra.recs), len(rb.recs))
		}
		if maxB > 16 {
			compacted++
		}
	}
	if compacted < 50 {
		t.Fatalf("compaction exercised in only %d of 300 runs", compacted)
	}
	t.Logf("compaction exercised in %d of 300 runs", compacted)
}
