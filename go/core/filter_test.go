package core

import (
	"math"
	"sort"
	"sync"
	"testing"
)

type recSink struct{ recs []Record }

func (s *recSink) Emit(r *Record) {
	c := *r
	if r.Sketch != nil {
		sk := *r.Sketch
		c.Sketch = &sk
	}
	s.recs = append(s.recs, c)
}

type rng uint64

func (g *rng) next() uint64 {
	x := uint64(*g)
	x ^= x << 13
	x ^= x >> 7
	x ^= x << 17
	*g = rng(x)
	return x
}
func (g *rng) n(k uint64) uint64 { return g.next() % k }

const ms = int64(1_000_000)

func testTable(t testing.TB, budget uint32, keep uint32) *Table {
	spec := DefaultTableSpec(1)
	spec.Default.Config.Budget = budget
	spec.Default.Config.SampleKeep = keep
	spec.Default.Config.ExpectedIntervalNs = 1_000 * ms
	tb, err := NewTable(spec)
	if err != nil {
		t.Fatal(err)
	}
	return tb
}

func TestArith(t *testing.T) {
	cases := []struct{ a, b, add, sub int64 }{
		{math.MaxInt64, 1, math.MaxInt64, math.MaxInt64 - 1},
		{math.MinInt64, -1, math.MinInt64, math.MinInt64 + 1},
		{math.MinInt64, 1, math.MinInt64 + 1, math.MinInt64},
		{0, math.MinInt64, math.MinInt64, math.MaxInt64},
		{-5, 3, -2, -8},
	}
	for _, c := range cases {
		if g := satAdd(c.a, c.b); g != c.add {
			t.Errorf("satAdd(%d,%d)=%d want %d", c.a, c.b, g, c.add)
		}
		if g := satSub(c.a, c.b); g != c.sub {
			t.Errorf("satSub(%d,%d)=%d want %d", c.a, c.b, g, c.sub)
		}
	}
	if floorTo(-1, 10) != -10 || floorTo(10, 10) != 10 || floorTo(19, 10) != 10 || floorTo(math.MinInt64, 3) != math.MinInt64 {
		t.Error("floorTo")
	}
	if satMulU32(math.MaxInt64/2, 3) != math.MaxInt64 || satMulU32(-math.MaxInt64/2, 3) != math.MinInt64 {
		t.Error("satMul")
	}
	if ewma3(0, -1) != -1 || ewma3(0, 7) != 0 || ewma3(0, 8) != 1 {
		t.Error("ewma floor")
	}
	if lagMs(-5) != 0 || lagMs(1_999_999) != 1 || lagMs(math.MaxInt64) != math.MaxUint32 {
		t.Error("lagMs")
	}
	if Confidence(FlagCorrupt|FlagOverflow) != 0 || Confidence(0) != 255 || Confidence(FlagTooRapid|FlagSummarised) != 239 {
		t.Error("confidence")
	}
}

func TestSketchCollapse(t *testing.T) {
	val := func(e, m uint64) float64 { return math.Float64frombits(e<<52 | m<<47) }
	var s Sketch
	for k := uint64(0); k < 64; k++ {
		s.Insert(val(1000+k, 0))
	}
	s.Insert(val(2000, 0))
	if i, c := s.Bin(0); i != 1000*32 || c != 2 {
		t.Fatalf("bin0 %d %d", i, c)
	}
	s.Insert(val(10, 0))
	if i, c := s.Bin(0); i != 10*32 || c != 3 {
		t.Fatalf("bin0 %d %d", i, c)
	}
	s.Insert(val(500, 0))
	if i, c := s.Bin(0); i != 10*32 || c != 4 || s.Len() != 64 || s.Total() != 67 {
		t.Fatalf("bin0 %d %d", i, c)
	}
	for _, v := range []float64{0, math.Copysign(0, -1), -1, math.NaN(), math.Inf(1), math.Inf(-1)} {
		s.Insert(v)
	}
	if s.Zero != 2 || s.Negative != 1 || s.Nonfinite != 3 {
		t.Fatal("classify")
	}
	if BinIndex(1.0) != 1023*32 || BinIndex(1.5) != 1023*32+16 || BinIndex(math.MaxFloat64) != 2046*32+31 {
		t.Fatal("BinIndex")
	}
}

func TestTimerOrder(t *testing.T) {
	h := newTimerHeap(8)
	keys := [][2]int64{{5, 3}, {1, 9}, {5, 1}, {3, 3}, {1, 2}, {7, 0}, {0, 4}, {9, 9}, {2, 1}}
	for i, k := range keys {
		h.push(uint32(i), uint64(k[1]), k[0])
	}
	h.rekeyTop(8)
	var got [][2]int64
	for len(h.heap) > 0 {
		e := h.heap[0]
		got = append(got, [2]int64{e.deadline, int64(e.series)})
		h.pop()
	}
	want := [][2]int64{{1, 2}, {1, 9}, {2, 1}, {3, 3}, {5, 1}, {5, 3}, {7, 0}, {8, 4}, {9, 9}}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("got %v", got)
		}
	}
}

// A table swap that shortens the staleness deadline must fire at the earlier
// deadline (the lazy heap's decrease path).
func TestDeadlineMovesEarlier(t *testing.T) {
	spec := DefaultTableSpec(1)
	f := NewFilterWithCapacity(MustTable(spec), 4)
	var s recSink
	f.Observe(&Sample{Series: 1, ArrivalNs: 0, Value: 1}, &s)
	spec.Version = 2
	spec.Default.Config.ExpectedIntervalNs = 1000 * ms
	f.Publish(MustTable(spec))
	f.Observe(&Sample{Series: 1, EventNs: 1, ArrivalNs: 1, Value: 2}, &s)
	s.recs = s.recs[:0]
	f.Tick(3000*ms+1, &s)
	if len(s.recs) != 1 || s.recs[0].Kind != RecordMissing || s.recs[0].DeadlineNs != 3000*ms+1 {
		t.Fatalf("%+v", s.recs)
	}
	f.Tick(100_000*ms, &s)
	if len(s.recs) != 1 {
		t.Fatalf("fired twice: %+v", s.recs)
	}
}

func TestTableValidation(t *testing.T) {
	bad := []func(*TableSpec){
		func(s *TableSpec) { s.MaxSeries = 0 },
		func(s *TableSpec) { s.Default.Config.WindowNs = 0 },
		func(s *TableSpec) { s.Default.Config.ExpectedIntervalNs = -1 },
		func(s *TableSpec) { s.Default.Config.SampleKeep = 0 },
		func(s *TableSpec) { s.Default.Config.Budget = 0 },
		func(s *TableSpec) { s.Default.Config.Min = math.NaN() },
		func(s *TableSpec) { s.Default.Config.Min, s.Default.Config.Max = 2, 1 },
		func(s *TableSpec) {
			e := s.Default
			e.Config.MaxStep = math.NaN()
			s.Series = map[uint64]SeriesEntry{7: e}
		},
	}
	for i, m := range bad {
		s := DefaultTableSpec(1)
		m(&s)
		if _, err := NewTable(s); err == nil {
			t.Errorf("case %d accepted", i)
		}
	}
	f := NewFilterWithCapacity(MustTable(DefaultTableSpec(3)), 4)
	if f.Publish(MustTable(DefaultTableSpec(3))) == nil {
		t.Error("same version accepted")
	}
	bs := DefaultTableSpec(9)
	bs.Default.Config.Budget = 0
	if f.PublishSpec(bs) == nil || f.Stats().RejectedTables != 2 {
		t.Error("invalid table accepted")
	}
	if f.Publish(MustTable(DefaultTableSpec(4))) != nil {
		t.Error("newer rejected")
	}
}

func TestChecks(t *testing.T) {
	spec := DefaultTableSpec(1)
	c := spec.Default
	c.Config.Kind = KindCounter
	c.Config.Min = 0
	g := spec.Default
	g.Config.Min, g.Config.Max, g.Config.MaxStep = 0, 100, 10
	spec.Series = map[uint64]SeriesEntry{1: c, 2: g}
	f := NewFilterWithCapacity(MustTable(spec), 8)
	var s recSink
	obs := func(id uint64, ev, arr int64, seq uint64, v float64) uint16 {
		s.recs = s.recs[:0]
		f.Observe(&Sample{Series: id, EventNs: ev, ArrivalNs: arr, Seq: seq, Value: v}, &s)
		return s.recs[len(s.recs)-1].Verdict.Flags
	}
	if fl := obs(1, 0, 1*ms, 1, 10); fl != 0 {
		t.Fatalf("first %x", fl)
	}
	if fl := obs(1, 10*ms, 11*ms, 2, 5); fl != FlagOverflow {
		t.Fatalf("counter reset %x", fl)
	}
	if fl := obs(1, 5*ms, 12*ms, 3, 1); fl != FlagOutOfOrder {
		t.Fatalf("held-back counter sample %x", fl)
	}
	if fl := obs(1, 20*ms, 13*ms, 2, 6); fl != FlagOutOfOrder {
		t.Fatalf("seq repeat %x", fl)
	}
	if fl := obs(2, 0, 14*ms, 0, 50); fl != 0 {
		t.Fatalf("gauge %x", fl)
	}
	if fl := obs(2, 1*ms, 15*ms, 0, 70); fl != FlagCorrupt {
		t.Fatalf("max_step %x", fl)
	}
	if fl := obs(2, 2*ms, 16*ms, 0, math.Inf(1)); fl != FlagOverflow {
		t.Fatalf("+inf %x", fl)
	}
	if fl := obs(2, 3*ms, 17*ms, 0, math.NaN()); fl != FlagCorrupt {
		t.Fatalf("nan %x", fl)
	}
	if fl := obs(2, 5*int64(1e9), 18*ms, 0, 70); fl != FlagCorrupt {
		t.Fatalf("future %x", fl)
	}
	if v := s.recs[0].Verdict; v.Action != ActionAnnotate || v.Confidence != 55 {
		t.Fatalf("verdict %+v", v)
	}
}

// accounting checks property 1 over random streams: after flush, emitted
// 1+suppressed equals samples received, per series.
func TestAccountingRandom(t *testing.T) {
	g := rng(0x9e3779b97f4a7c15)
	for it := 0; it < 300; it++ {
		spec := DefaultTableSpec(1)
		spec.MaxSeries = 1 + g.n(6)
		spec.Default.Config.Budget = uint32(1 + g.n(4))
		spec.Default.Config.SampleKeep = uint32(1 + g.n(5))
		spec.Default.Config.WindowNs = int64(1+g.n(300)) * ms
		spec.Default.Config.ExpectedIntervalNs = int64(1+g.n(300)) * ms
		spec.Default.Config.StaleFactor = uint32(g.n(4))
		f := NewFilterWithCapacity(MustTable(spec), 8)
		got := map[uint64]uint64{}
		want := map[uint64]uint64{}
		sink := SinkFunc(func(r *Record) {
			got[r.Series] += r.AccountsFor()
			if r.Kind != RecordSample && r.Kind != RecordMissing && r.Verdict.Flags&FlagSummarised == 0 {
				t.Fatal("aggregate without SUMMARISED")
			}
		})
		clock := int64(0)
		for k := 0; k < 400; k++ {
			switch g.n(30) {
			case 0:
				f.Tick(clock+int64(g.n(1000))*ms, sink)
			case 1:
				f.Flush(sink)
			default:
				id := g.n(8)
				clock += int64(g.n(20)) * ms
				vals := []float64{0, 1, 2, math.NaN(), math.Inf(1)}
				f.Observe(&Sample{Series: id, EventNs: clock - int64(g.n(5))*ms, ArrivalNs: clock, Seq: g.n(3), Value: vals[g.n(5)]}, sink)
				want[id]++
			}
		}
		f.Flush(sink)
		for id, n := range want {
			if got[id] != n {
				t.Fatalf("iter %d series %d: accounted %d, received %d", it, id, got[id], n)
			}
		}
	}
}

func TestOverflowUnchecked(t *testing.T) {
	spec := DefaultTableSpec(1)
	spec.MaxSeries = 2
	f := NewFilter(MustTable(spec))
	var s recSink
	for id := uint64(0); id < 4; id++ {
		f.Observe(&Sample{Series: id, ArrivalNs: int64(id), Value: 1}, &s)
	}
	if s.recs[3].Verdict.Flags != FlagUnchecked || f.Stats().OverflowSeries != 2 {
		t.Fatalf("%+v %+v", s.recs[3].Verdict, f.Stats())
	}
}

func TestStaleOrder(t *testing.T) {
	f := NewFilterWithCapacity(testTable(t, 100, 16), 16)
	var s recSink
	for _, id := range []uint64{9, 3, 5} {
		f.Observe(&Sample{Series: id, ArrivalNs: 0, Value: 1}, &s)
	}
	f.Observe(&Sample{Series: 1, ArrivalNs: 1, Value: 1}, &s)
	s.recs = s.recs[:0]
	f.Tick(10_000*ms, &s)
	var ids []uint64
	for _, r := range s.recs {
		ids = append(ids, r.Series)
	}
	if len(ids) != 4 || ids[0] != 3 || ids[1] != 5 || ids[2] != 9 || ids[3] != 1 {
		t.Fatalf("order %v", ids)
	}
	// MISSING carried by the next sample
	s.recs = s.recs[:0]
	f.Observe(&Sample{Series: 3, EventNs: 10_001 * ms, ArrivalNs: 10_001 * ms, Value: 1}, &s)
	if s.recs[0].Verdict.Flags&FlagMissing == 0 {
		t.Fatal("missing not carried")
	}
}

func TestSharedTableRace(t *testing.T) {
	sh := NewSharedTable(MustTable(DefaultTableSpec(1)))
	var wg sync.WaitGroup
	for w := 0; w < 4; w++ {
		wg.Add(1)
		go func(w int) {
			defer wg.Done()
			f := NewFilterWithCapacity(sh.Load(), 64)
			var c CountingSink
			for i := 0; i < 20000; i++ {
				f.Sync(sh)
				f.Observe(&Sample{Series: uint64(i % 64), ArrivalNs: int64(i) * ms, EventNs: int64(i) * ms, Value: float64(i)}, &c)
			}
			f.Flush(&c)
			if c.Accounted != 20000 {
				t.Errorf("accounted %d", c.Accounted)
			}
		}(w)
	}
	for v := uint16(2); v < 500; v++ {
		sh.Store(MustTable(DefaultTableSpec(v)))
	}
	wg.Wait()
}

// ladderTraffic drives a filter through every rung, staleness and flush.
type ladderTraffic struct {
	f     *Filter
	g     rng
	clock int64
	n     uint64
	batch []Sample
}

func newLadderTraffic(nSeries int) *ladderTraffic {
	spec := DefaultTableSpec(1)
	spec.Default.Config.Budget = 4
	spec.Default.Config.SampleKeep = 4
	spec.Default.Config.ExpectedIntervalNs = 100 * ms
	spec.Default.Config.WindowNs = 100 * ms
	return &ladderTraffic{f: NewFilterWithCapacity(MustTable(spec), nSeries), g: 12345, batch: make([]Sample, 0, 4096)}
}

// step emits one round: quiet series, a dedup burst, a summarise burst, a
// sample-rung burst, retirements, a silent gap long enough to fire staleness,
// and a flush.
func (l *ladderTraffic) step(out Sink) {
	l.batch = l.batch[:0]
	add := func(id uint64, k int, dt int64, val func(int) float64) {
		for j := 0; j < k; j++ {
			l.clock += dt
			l.n++
			l.batch = append(l.batch, Sample{Series: id, EventNs: l.clock - ms, ArrivalNs: l.clock, Seq: l.n, Value: val(j)})
		}
	}
	add(1, 3, 20*ms, func(j int) float64 { return float64(j) })
	add(2, 12, ms/4, func(j int) float64 { return float64(j / 3) })
	add(3, 50, ms/8, func(j int) float64 { return float64(j%7) - 1 })
	add(4, 200, ms/16, func(j int) float64 { return float64(j) * 0.5 })
	add(5+l.g.n(64), 5, ms, func(j int) float64 { return math.NaN() })
	for i := range l.batch {
		l.f.Observe(&l.batch[i], out)
	}
	l.f.Retire(5+l.g.n(64), out) // pod churn: retire and later recreate
	l.f.Retire(4, out)
	l.clock += 1000 * ms
	l.f.Tick(l.clock, out)
	l.f.Flush(out)
}

func TestZeroAllocs(t *testing.T) {
	l := newLadderTraffic(128)
	var c CountingSink
	rungs := map[Action]int{}
	act := SinkFunc(func(r *Record) { rungs[r.Verdict.Action]++ })
	for i := 0; i < 200; i++ {
		l.step(act)
	}
	for _, a := range []Action{ActionPass, ActionAnnotate, ActionDedup, ActionSummarise, ActionSample, ActionMissing} {
		if rungs[a] == 0 {
			t.Fatalf("traffic never produced action %v: %v", a, rungs)
		}
	}
	if n := testing.AllocsPerRun(200, func() { l.step(&c) }); n != 0 {
		t.Fatalf("allocs per round = %v", n)
	}
}

func TestFlushOrder(t *testing.T) {
	f := NewFilterWithCapacity(testTable(t, 1, 16), 16)
	var s recSink
	for k := 0; k < 3; k++ {
		for _, id := range []uint64{7, 2, 5} {
			f.Observe(&Sample{Series: id, ArrivalNs: int64(k), Value: 1}, &s)
		}
	}
	s.recs = s.recs[:0]
	f.Flush(&s)
	ids := []uint64{}
	for _, r := range s.recs {
		ids = append(ids, r.Series)
	}
	if !sort.SliceIsSorted(ids, func(i, j int) bool { return ids[i] < ids[j] }) || len(ids) != 3 {
		t.Fatalf("%v", ids)
	}
}
