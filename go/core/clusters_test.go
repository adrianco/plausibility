package core

// Template clusters (hot-path.md section 2.2b, revision 7), mirroring
// crates/plausibility-core/tests/clusters.rs.

import (
	"maps"
	"reflect"
	"runtime"
	"slices"
	"testing"
)

const sec = 1000 * ms

func clusterTable(version uint16, budget uint32, clusters map[uint64]uint32) *Table {
	spec := DefaultTableSpec(version)
	spec.Default.Config.Budget = budget
	spec.Default.Config.ExpectedIntervalNs = 1000 * sec
	spec.Default.Config.Warmup = 1000
	spec.Clusters = clusters
	return MustTable(spec)
}

func clusterObs(f *Filter, series uint64, t int64, v float64) []Record {
	var s recSink
	f.Observe(&Sample{Series: series, EventNs: t, ArrivalNs: t, Value: v}, &s)
	return s.recs
}

func accountingOf(recs []Record) map[uint64]uint64 {
	m := map[uint64]uint64{}
	for i := range recs {
		r := &recs[i]
		if r.Kind == RecordMissing {
			m[r.Series] += 0
			continue
		}
		m[r.Series] += 1 + uint64(r.Verdict.Suppressed)
	}
	return m
}

func TestClusterRep(t *testing.T) {
	tb := clusterTable(1, 100, map[uint64]uint32{50: 7, 9: 7, 30: 7, 4: 8, 11: 9, 10: 9})
	for _, c := range [][2]uint64{{50, 9}, {30, 9}, {9, 9}, {4, 4}, {11, 10}, {12, 12}} {
		if got := tb.Rep(c[0]); got != c[1] {
			t.Errorf("Rep(%d) = %d, want %d", c[0], got, c[1])
		}
	}
	if got := MustTable(DefaultTableSpec(1)).Rep(^uint64(0)); got != ^uint64(0) {
		t.Fatal(got)
	}
}

func TestClusterMembersCollapse(t *testing.T) {
	run := func(clusters map[uint64]uint32) ([]Record, *Filter) {
		f := NewFilterWithCapacity(clusterTable(1, 4, clusters), 8)
		var out []Record
		for k := int64(0); k < 12; k++ {
			out = append(out, clusterObs(f, 21+uint64(k%3), 10*ms+k*ms, 1)...)
		}
		var s recSink
		f.Flush(&s)
		return append(out, s.recs...), f
	}
	out, f := run(map[uint64]uint32{21: 3, 22: 3, 23: 3})
	if !reflect.DeepEqual(accountingOf(out), map[uint64]uint64{21: 12}) || f.Stats().SeriesCount != 1 {
		t.Fatalf("%v %+v", accountingOf(out), f.Stats())
	}
	if len(out) != 5 || out[3].Kind != RecordSample || out[3].Sample.Series != 21 || out[3].Sample.EventNs != 13*ms {
		t.Fatalf("%+v", out)
	}
	if out[4].Kind != RecordRun || out[4].Count != 8 || out[4].FirstNs != 14*ms || out[4].Verdict.Flags&FlagTooRapid == 0 {
		t.Fatalf("%+v", out[4])
	}
	out, _ = run(nil)
	if len(accountingOf(out)) != 3 {
		t.Fatalf("%v", accountingOf(out))
	}
	for i := range out {
		if out[i].Verdict.Flags&FlagTooRapid != 0 {
			t.Fatalf("%+v", out[i])
		}
	}
}

func TestClusterLazyRetire(t *testing.T) {
	f := NewFilterWithCapacity(clusterTable(1, 1, nil), 8)
	out := clusterObs(f, 8, 0, 5)
	out = append(out, clusterObs(f, 8, ms, 5)...)
	if len(out) != 1 {
		t.Fatalf("%+v", out)
	}
	if err := f.Publish(clusterTable(2, 1, map[uint64]uint32{3: 1, 8: 1})); err != nil {
		t.Fatal(err)
	}
	got := clusterObs(f, 8, 2*ms, 5)
	if len(got) != 2 || got[0].Kind != RecordRun || got[0].Series != 8 || got[0].Count != 1 || got[0].FirstNs != ms {
		t.Fatalf("%+v", got)
	}
	if got[1].Kind != RecordSample || got[1].Sample.Series != 3 || got[1].Sample.EventNs != 2*ms ||
		got[1].Verdict.Action != ActionPass || got[1].Verdict.Flags != 0 || got[1].Verdict.ThresholdVersion != 2 {
		t.Fatalf("%+v", got[1])
	}
	if f.Stats().SeriesCount != 1 {
		t.Fatalf("%+v", f.Stats())
	}
	out = append(out, got...)
	var s recSink
	f.Tick(10_000*sec, &s)
	var missing []uint64
	for _, r := range s.recs {
		if r.Kind == RecordMissing {
			missing = append(missing, r.Series)
		}
	}
	if !slices.Equal(missing, []uint64{3}) {
		t.Fatalf("missing %v", missing)
	}
	out = append(out, s.recs...)
	s.recs = nil
	f.Flush(&s)
	out = append(out, s.recs...)
	if !maps.Equal(accountingOf(out), map[uint64]uint64{3: 1, 8: 2}) {
		t.Fatalf("%v", accountingOf(out))
	}
}

func TestClusterRepresentativeChange(t *testing.T) {
	f := NewFilterWithCapacity(clusterTable(1, 1, map[uint64]uint32{5: 7, 9: 7}), 8)
	out := clusterObs(f, 9, 0, 1)
	out = append(out, clusterObs(f, 5, ms, 1)...)
	if len(out) != 1 || out[0].Series != 5 {
		t.Fatalf("%+v", out)
	}
	if err := f.Publish(clusterTable(2, 1, map[uint64]uint32{5: 7, 9: 7, 2: 7})); err != nil {
		t.Fatal(err)
	}
	got := clusterObs(f, 9, 2*ms, 1)
	if len(got) != 1 || got[0].Series != 2 {
		t.Fatalf("%+v", got)
	}
	out = append(out, got...)
	got = clusterObs(f, 5, 3*ms, 1)
	if len(got) != 1 || got[0].Kind != RecordRun || got[0].Series != 5 || got[0].Count != 1 {
		t.Fatalf("%+v", got)
	}
	out = append(out, got...)
	var s recSink
	f.Flush(&s)
	out = append(out, s.recs...)
	if !maps.Equal(accountingOf(out), map[uint64]uint64{2: 2, 5: 2}) || f.Stats().SeriesCount != 1 {
		t.Fatalf("%v %+v", accountingOf(out), f.Stats())
	}
}

func TestClusterNoneUnchanged(t *testing.T) {
	run := func(tb *Table) []Record {
		f := NewFilterWithCapacity(tb, 64)
		var s recSink
		x := uint64(0x1234_5678_9abc_def1)
		for k := int64(0); k < 20_000; k++ {
			x ^= x << 13
			x ^= x >> 7
			x ^= x << 17
			f.Observe(&Sample{Series: x % 40, EventNs: k * 50_000, ArrivalNs: k * 50_000, Value: float64((x >> 20) % 4)}, &s)
			if k%997 == 0 {
				f.Retire(x%41, &s)
			}
		}
		f.Flush(&s)
		return s.recs
	}
	singles := map[uint64]uint32{1000: 1, 1001: 1}
	for s := uint64(0); s < 40; s++ {
		singles[s] = uint32(s) + 100
	}
	plain := run(clusterTable(1, 3, nil))
	if len(plain) < 1000 || !reflect.DeepEqual(plain, run(clusterTable(1, 3, singles))) {
		t.Fatal("singleton clusters changed the output")
	}
}

func TestClusterColdAndConfigFollowRep(t *testing.T) {
	spec := DefaultTableSpec(1)
	spec.Default.Config.ExpectedIntervalNs = 1000 * sec
	e := spec.Default
	e.Config.Max = 10
	e.ColdFlags = FlagZeroed
	e.ColdValidUntilNs = 1<<63 - 1
	spec.Series = map[uint64]SeriesEntry{4: e}
	spec.Clusters = map[uint64]uint32{4: 1, 6: 1}
	f := NewFilterWithCapacity(MustTable(spec), 8)
	out := clusterObs(f, 6, 0, 20)
	if out[0].Sample.Series != 4 || out[0].Series != 4 || out[0].Verdict.Flags != FlagZeroed|FlagOverflow {
		t.Fatalf("%+v", out[0])
	}
}

func TestClusterAllocs(t *testing.T) {
	clusters := map[uint64]uint32{}
	for s := uint64(0); s < 64; s++ {
		clusters[s] = uint32(s / 8)
	}
	f := NewFilterWithCapacity(clusterTable(1, 4, nil), 128)
	var c CountingSink
	tm := int64(0)
	step := func() {
		for s := uint64(0); s < 64; s++ {
			tm += 10_000
			f.Observe(&Sample{Series: s, EventNs: tm, ArrivalNs: tm, Value: float64(s % 3)}, &c)
		}
	}
	step()
	t2 := clusterTable(2, 4, clusters)
	var m0, m1 runtime.MemStats
	runtime.ReadMemStats(&m0)
	if err := f.Publish(t2); err != nil {
		t.Fatal(err)
	}
	step() // members' pre-cluster state is retired lazily
	runtime.ReadMemStats(&m1)
	if n := m1.Mallocs - m0.Mallocs; n != 0 {
		t.Fatalf("%v allocations after the table swap", n)
	}
	if f.Stats().SeriesCount != 8 {
		t.Fatalf("%+v", f.Stats())
	}
	if n := testing.AllocsPerRun(20, step); n != 0 {
		t.Fatalf("%v allocations", n)
	}
}
