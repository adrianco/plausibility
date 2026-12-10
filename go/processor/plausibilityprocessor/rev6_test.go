package plausibilityprocessor

// Tests of the revision-6 mapping from OTLP to the hot path: counter epochs
// (start_ns from StartTimeUnixNano of cumulative sums), configuration
// classes, and retire; plus the replay clock (use_arrival_attribute).

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"testing"
	"time"

	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/pmetric"

	"github.com/adrianco/plausibility/go/core"
)

// captureSamples records every Sample the processor passes to the core.
func captureSamples(t *testing.T) *[]core.Sample {
	t.Helper()
	var got []core.Sample
	testHookObserve = func(s *core.Sample) { got = append(got, *s) }
	t.Cleanup(func() { testHookObserve = nil })
	return &got
}

// One metric of each OTLP shape, all with a StartTimestamp set.
func shapes(start, ev time.Time) pmetric.Metrics {
	md := pmetric.NewMetrics()
	ms := md.ResourceMetrics().AppendEmpty().ScopeMetrics().AppendEmpty().Metrics()
	add := func(name string, set func(m pmetric.Metric) pmetric.NumberDataPoint) {
		m := ms.AppendEmpty()
		m.SetName(name)
		dp := set(m)
		dp.SetStartTimestamp(pcommon.NewTimestampFromTime(start))
		dp.SetTimestamp(pcommon.NewTimestampFromTime(ev))
		dp.SetDoubleValue(1)
	}
	sum := func(temp pmetric.AggregationTemporality, mono bool) func(pmetric.Metric) pmetric.NumberDataPoint {
		return func(m pmetric.Metric) pmetric.NumberDataPoint {
			s := m.SetEmptySum()
			s.SetAggregationTemporality(temp)
			s.SetIsMonotonic(mono)
			return s.DataPoints().AppendEmpty()
		}
	}
	add("gauge", func(m pmetric.Metric) pmetric.NumberDataPoint { return m.SetEmptyGauge().DataPoints().AppendEmpty() })
	add("counter", sum(pmetric.AggregationTemporalityCumulative, true))
	add("updown", sum(pmetric.AggregationTemporalityCumulative, false))
	add("delta", sum(pmetric.AggregationTemporalityDelta, true))
	return md
}

// start_ns is the StartTimeUnixNano of cumulative sums only (hot-path.md
// 2.1); the class follows the OTLP kind when no rule or attribute applies.
func TestSampleMappingStartAndClass(t *testing.T) {
	got := captureSamples(t)
	p, _, _ := newMetrics(t, nil)
	start := t0.Add(-time.Hour)
	if err := p.ConsumeMetrics(context.Background(), shapes(start, t0)); err != nil {
		t.Fatal(err)
	}
	want := map[string]struct {
		start int64
		class uint32
		kind  core.Kind
	}{
		"gauge":   {0, 0, core.KindGauge},
		"counter": {start.UnixNano(), classOf(0, core.KindCounter), core.KindCounter},
		"updown":  {start.UnixNano(), classOf(0, core.KindGauge), core.KindGauge},
		"delta":   {0, classOf(0, core.KindDelta), core.KindDelta},
	}
	if len(*got) != 4 {
		t.Fatalf("%d samples", len(*got))
	}
	for name, w := range want {
		id := SeriesID(name)
		var s *core.Sample
		for i := range *got {
			if (*got)[i].Series == id {
				s = &(*got)[i]
			}
		}
		if s == nil {
			t.Fatalf("%s: no sample", name)
		}
		if s.StartNs != w.start || s.Class != w.class {
			t.Errorf("%s: start_ns %d class %#x, want %d %#x", name, s.StartNs, s.Class, w.start, w.class)
		}
		if k := lastMetrics.eng.table.Lookup(id, s.Class).Config.Kind; k != w.kind {
			t.Errorf("%s: kind %v, want %v", name, k, w.kind)
		}
	}
}

// A plausibility.class attribute is passed through as the sample's class and
// selects the threshold table's class entry; without it the default applies.
func TestExplicitClassFromThresholdTable(t *testing.T) {
	file := filepath.Join(t.TempDir(), "table.jsonl")
	line := `{"kind":"config","threshold_version":3,"max_series":1000,"global_budget":4294967295,"cold_enabled":false,` +
		`"default":{"kind":"gauge"},"series":{},"classes":{"7":{"max":10}}}` + "\n"
	if err := os.WriteFile(file, []byte(line), 0o600); err != nil {
		t.Fatal(err)
	}
	got := captureSamples(t)
	cfg := createDefaultConfig()
	cfg.ThresholdTableFile = file
	p, _, _ := newMetrics(t, cfg)
	md := build(nil,
		point{name: "classed", attrs: map[string]string{attrClass: "7"}, ev: t0, v: 50},
		point{name: "plain", ev: t0, v: 50})
	if err := p.ConsumeMetrics(context.Background(), md); err != nil {
		t.Fatal(err)
	}
	if (*got)[0].Class != 7 || (*got)[1].Class != 0 {
		t.Fatalf("classes %d %d", (*got)[0].Class, (*got)[1].Class)
	}
	eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
		want := int64(0)
		if name == "classed" {
			want = int64(core.FlagOverflow)
		}
		if f := intAttr(t, dp, attrFlags); f != want {
			t.Errorf("%s flags %d, want %d", name, f, want)
		}
		if intAttr(t, dp, attrThresholdVersion) != 3 {
			t.Errorf("threshold version %d", intAttr(t, dp, attrThresholdVersion))
		}
	})
}

// Counters inferred from the OTLP type flag a decrease without a declared
// restart as OVERFLOW; gauges do not. A rule's kind overrides the OTLP kind.
func TestKindFromOTLPTypeAndRule(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.Metrics = []Rule{{Name: "forced", Config: SeriesConfig{Kind: "counter"}}}
	p, _, _ := newMetrics(t, cfg)
	start := t0.Add(-time.Hour)
	flags := map[string]int64{}
	for i, v := range []float64{10, 5} {
		ev := t0.Add(time.Duration(i-2) * time.Second)
		md := build(nil,
			point{name: "c", sum: true, start: start, ev: ev, v: v},
			point{name: "g", ev: ev, v: v},
			point{name: "forced", ev: ev, v: v})
		_ = p.ConsumeMetrics(context.Background(), md)
		eachPoint(md, func(name string, dp pmetric.NumberDataPoint) { flags[name] = intAttr(t, dp, attrFlags) })
	}
	if flags["c"] != int64(core.FlagOverflow) || flags["g"] != 0 || flags["forced"] != int64(core.FlagOverflow) {
		t.Fatalf("flags %v", flags)
	}
}

// A sample from before a declared restart (older start_ns) is out of order,
// not overflow (hot-path.md 6.1a, 6.4); after the restart sequence numbers
// begin again without OUT_OF_ORDER.
func TestCounterOldEpochIsOutOfOrder(t *testing.T) {
	p, _, _ := newMetrics(t, nil)
	s1, s2 := t0.Add(-time.Hour), t0.Add(-10*time.Second)
	type pt struct {
		start time.Time
		seq   int
		v     float64
	}
	var flags []int64
	for i, c := range []pt{{s1, 7, 100}, {s1, 8, 110}, {s2, 1, 3}, {s1, 9, 120}, {s2, 2, 5}} {
		md := build(nil, point{name: "req", sum: true, start: c.start, ev: t0.Add(time.Duration(i-6) * time.Second), v: c.v,
			attrs: map[string]string{"seq": strconv.Itoa(c.seq)}})
		_ = p.ConsumeMetrics(context.Background(), md)
		eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) { flags = append(flags, intAttr(t, dp, attrFlags)) })
	}
	want := []int64{0, 0, 0, int64(core.FlagOutOfOrder), 0}
	for i := range want {
		if flags[i] != want[i] {
			t.Fatalf("flags %v, want %v", flags, want)
		}
	}
}

// Retire on a staleness marker flushes the series' pending run (section
// 7.5), emits no Missing record, and a later sample starts a new series: no
// MISSING flag for the gap and a fresh counter (no OVERFLOW on a lower value).
func TestRetireFlushesRunWithoutMissing(t *testing.T) {
	b := uint32(2)
	cfg := createDefaultConfig()
	cfg.Default.Budget = &b
	p, sink, clk := newMetrics(t, cfg)
	start := t0.Add(-time.Hour)
	sent := 0
	for i := 0; i < 8; i++ {
		clk.Advance(10 * time.Millisecond)
		_ = p.ConsumeMetrics(context.Background(), build(nil, point{name: "c", sum: true, start: start, ev: clk.Now(), v: 42}))
		sent++
	}
	accounted := int64(0)
	for _, md := range sink.AllMetrics() {
		eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) { accounted += 1 + intAttr(t, dp, attrSuppressed) })
	}
	if accounted == int64(sent) {
		t.Fatal("no run pending before retire")
	}
	sink.Reset()
	marker := build(nil, point{name: "c", sum: true, start: start, ev: clk.Now(), v: 0})
	marker.ResourceMetrics().At(0).ScopeMetrics().At(0).Metrics().At(0).Sum().DataPoints().At(0).
		SetFlags(pmetric.DefaultDataPointFlags.WithNoRecordedValue(true))
	_ = p.ConsumeMetrics(context.Background(), marker)
	var run bool
	for _, md := range sink.AllMetrics() {
		eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
			if name == "plausibility.missing" {
				t.Error("retire emitted a Missing record")
			}
			if _, ok := dp.Attributes().Get(attrCount); ok {
				run = true
				accounted += 1 + intAttr(t, dp, attrSuppressed)
				if s := dp.StartTimestamp(); s != pcommon.NewTimestampFromTime(start) {
					t.Errorf("run start timestamp %v", s)
				}
			}
		})
	}
	if !run || accounted != int64(sent) {
		t.Fatalf("run flushed %v, accounted %d of %d", run, accounted, sent)
	}
	if st := lastMetrics.eng.f.Stats(); st.SeriesCount != 0 || len(lastMetrics.meta) != 0 {
		t.Fatalf("not retired: %+v", st)
	}
	// Long after (past the staleness deadline), the same id with a lower value.
	clk.Advance(time.Minute)
	tickMetrics(t, p)
	md := build(nil, point{name: "c", sum: true, start: start, ev: clk.Now(), v: 1})
	_ = p.ConsumeMetrics(context.Background(), md)
	eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
		if f := intAttr(t, dp, attrFlags); f != 0 {
			t.Fatalf("new series flags %d", f)
		}
	})
}

// With use_arrival_attribute, time is the data's: a tick while the wall
// clock is far ahead of the replayed arrival times must not report replayed
// series missing, nor make later samples delayed.
func TestReplayClockIgnoresWallTime(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.UseArrivalAttribute = true
	p, sink, clk := newMetrics(t, cfg)
	base := t0.Add(-24 * time.Hour) // replayed traffic from yesterday
	send := func(at time.Duration) pmetric.Metrics {
		ts := base.Add(at)
		md := build(nil, point{name: "g", ev: ts, v: 1,
			attrs: map[string]string{attrArrival: strconv.FormatInt(ts.UnixNano(), 10)}})
		_ = p.ConsumeMetrics(context.Background(), md)
		return md
	}
	mp := lastMetrics
	mp.tick(context.Background()) // before any data: must not move time to the wall clock
	send(0)
	clk.Advance(time.Hour)
	mp.tick(context.Background())
	for _, md := range sink.AllMetrics() {
		eachPoint(md, func(name string, _ pmetric.NumberDataPoint) {
			if name == "plausibility.missing" {
				t.Fatal("tick at wall time reported a replayed series missing")
			}
		})
	}
	md := send(10 * time.Second)
	eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
		if f := intAttr(t, dp, attrFlags); f != 0 || intAttr(t, dp, attrLagMs) != 0 {
			t.Fatalf("replayed sample flags %d lag %d", f, intAttr(t, dp, attrLagMs))
		}
	})
	// Staleness still fires in data time.
	sink.Reset()
	md = build(nil, point{name: "h", ev: base.Add(time.Minute), v: 1,
		attrs: map[string]string{attrArrival: strconv.FormatInt(base.Add(time.Minute).UnixNano(), 10)}})
	_ = p.ConsumeMetrics(context.Background(), md)
	missing := 0
	eachPoint(md, func(name string, _ pmetric.NumberDataPoint) {
		if name == "plausibility.missing" {
			missing++
		}
	})
	if missing != 1 {
		t.Fatalf("missing records in data time: %d", missing)
	}
}

// remove_attributes strips per-point inputs from judged points (after they
// were used: the arrival attribute still drives time and seq still counts).
func TestRemoveAttributes(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.UseArrivalAttribute = true
	cfg.RemoveAttributes = []string{attrSeq, attrArrival}
	p, _, _ := newMetrics(t, cfg)
	var flags []int64
	for i, seq := range []string{"5", "4"} {
		ts := t0.Add(time.Duration(i) * time.Second)
		md := build(nil, point{name: "g", ev: ts, v: 1, attrs: map[string]string{
			attrSeq: seq, attrArrival: strconv.FormatInt(ts.UnixNano(), 10), "zone": "a"}})
		_ = p.ConsumeMetrics(context.Background(), md)
		eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
			flags = append(flags, intAttr(t, dp, attrFlags))
			if _, ok := dp.Attributes().Get(attrSeq); ok {
				t.Error("seq not removed")
			}
			if _, ok := dp.Attributes().Get(attrArrival); ok {
				t.Error("arrival not removed")
			}
			if strAttr(dp, "zone") != "a" {
				t.Error("zone removed")
			}
		})
	}
	if flags[0] != 0 || flags[1] != int64(core.FlagOutOfOrder) {
		t.Fatalf("flags %v (seq must be read before removal)", flags)
	}
}
