package core

import (
	"math"
	"testing"
)

func TestCounterEpoch(t *testing.T) {
	spec := DefaultTableSpec(1)
	spec.Default.Config.Kind = KindCounter
	f := NewFilterWithCapacity(MustTable(spec), 4)
	var s recSink
	obs := func(ev int64, seq uint64, v float64, start int64) uint16 {
		s.recs = s.recs[:0]
		f.Observe(&Sample{Series: 1, EventNs: ev, ArrivalNs: ev + ms, Seq: seq, Value: v, StartNs: start}, &s)
		return s.recs[len(s.recs)-1].Verdict.Flags
	}
	if fl := obs(10*ms, 50, 1000, 100); fl != 0 {
		t.Fatalf("%x", fl)
	}
	// Restart: new epoch, counter and seq start again; no OVERFLOW or OUT_OF_ORDER.
	if fl := obs(20*ms, 1, 3, 200); fl != 0 {
		t.Fatalf("epoch change flagged %x", fl)
	}
	if fl := obs(30*ms, 2, 5, 200); fl != 0 {
		t.Fatalf("after restart %x", fl)
	}
	// A late sample from the old epoch is out of order.
	if fl := obs(40*ms, 51, 1001, 100); fl != FlagOutOfOrder {
		t.Fatalf("old epoch %x", fl)
	}
	// Without a declared epoch, a decrease is still OVERFLOW.
	if fl := obs(50*ms, 3, 1, 0); fl != FlagOverflow {
		t.Fatalf("undeclared reset %x", fl)
	}
}

func TestRetire(t *testing.T) {
	spec := DefaultTableSpec(1)
	spec.MaxSeries = 2
	spec.Default.Config.Budget = 1
	f := NewFilterWithCapacity(MustTable(spec), 2)
	var s recSink
	for k := int64(0); k < 3; k++ {
		f.Observe(&Sample{Series: 1, EventNs: k, ArrivalNs: k, Value: 7}, &s)
	}
	f.Observe(&Sample{Series: 2, ArrivalNs: 3, Value: 1}, &s)
	s.recs = s.recs[:0]
	if !f.Retire(1, &s) || f.Retire(99, &s) {
		t.Fatal("retire result")
	}
	if len(s.recs) != 1 || s.recs[0].Kind != RecordRun || s.recs[0].Count != 2 {
		t.Fatalf("retire flush %+v", s.recs)
	}
	// Slot freed: a new series fits under the cap of 2.
	f.Observe(&Sample{Series: 3, ArrivalNs: 4, Value: 1}, &s)
	if f.Stats().OverflowSeries != 0 || f.Stats().SeriesCount != 2 {
		t.Fatalf("%+v", f.Stats())
	}
	// No Missing for the retired series.
	s.recs = s.recs[:0]
	f.Tick(1_000_000*ms, &s)
	for _, r := range s.recs {
		if r.Series == 1 {
			t.Fatalf("missing for retired series: %+v", r)
		}
	}
	if len(s.recs) != 2 {
		t.Fatalf("want missing for 2 and 3, got %d", len(s.recs))
	}
}

func TestIndexDeleteRandom(t *testing.T) {
	g := rng(77)
	f := NewFilterWithCapacity(MustTable(DefaultTableSpec(1)), 64)
	live := map[uint64]bool{}
	var c CountingSink
	clock := int64(0)
	for it := 0; it < 200000; it++ {
		id := g.n(200) * 0x10001 // collide in the index
		clock++
		if g.n(3) == 0 {
			if f.Retire(id, &c) != live[id] {
				t.Fatalf("retire %d: live=%v", id, live[id])
			}
			delete(live, id)
		} else {
			before := f.Stats().OverflowSeries
			f.Observe(&Sample{Series: id, ArrivalNs: clock, EventNs: clock, Value: 1}, &c)
			if f.Stats().OverflowSeries == before {
				live[id] = true
			} else if live[id] {
				t.Fatal("live series overflowed")
			}
		}
		if it%1000 == 0 {
			for id := uint64(0); id < 200; id++ {
				i, _ := f.lookupIdx(id * 0x10001)
				if (i >= 0) != live[id*0x10001] {
					t.Fatalf("index inconsistent for %d", id)
				}
			}
			if f.Stats().SeriesCount != len(live) {
				t.Fatalf("count %d vs %d", f.Stats().SeriesCount, len(live))
			}
		}
	}
}

func TestClasses(t *testing.T) {
	spec := DefaultTableSpec(1)
	cl := spec.Default
	cl.Config.Max = 10
	spec.Classes = map[uint32]SeriesEntry{5: cl}
	se := spec.Default
	se.Config.Max = 1000
	spec.Series = map[uint64]SeriesEntry{9: se}
	f := NewFilterWithCapacity(MustTable(spec), 8)
	var s recSink
	f.Observe(&Sample{Series: 1, Class: 5, Value: 50}, &s)
	f.Observe(&Sample{Series: 2, Class: 6, Value: 50}, &s) // unknown class: default
	f.Observe(&Sample{Series: 9, Class: 5, Value: 50}, &s) // series entry wins
	want := []uint16{FlagOverflow, 0, 0}
	for i, w := range want {
		if s.recs[i].Verdict.Flags != w {
			t.Fatalf("record %d flags %x want %x", i, s.recs[i].Verdict.Flags, w)
		}
	}
	bad := DefaultTableSpec(2)
	bc := bad.Default
	bc.Config.Min = math.NaN()
	bad.Classes = map[uint32]SeriesEntry{1: bc}
	if _, err := NewTable(bad); err == nil {
		t.Fatal("invalid class accepted")
	}
}
