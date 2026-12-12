package plausibilityprocessor

import (
	"context"
	"reflect"
	"testing"
	"time"

	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/pmetric"

	"github.com/adrianco/plausibility/go/core"
)

const (
	testScope   = "io.example/receiver"
	testVersion = "1.2.3"
	testSchema  = "https://opentelemetry.io/schemas/1.26.0"
)

// buildScoped is build with a non-empty scope (name, version, schema URL,
// attributes), so that markers can be checked to reproduce it.
func buildScoped(pts ...point) pmetric.Metrics {
	md := build(map[string]string{"host": "h1"}, pts...)
	sm := md.ResourceMetrics().At(0).ScopeMetrics().At(0)
	sm.SetSchemaUrl(testSchema)
	sm.Scope().SetName(testScope)
	sm.Scope().SetVersion(testVersion)
	sm.Scope().Attributes().PutStr("library", "x")
	return md
}

type marker struct {
	scope  pmetric.ScopeMetrics
	metric pmetric.Metric
	dp     pmetric.NumberDataPoint
	res    pcommon.Map
}

// markers collects the NoRecordedValue points in md.
func markers(md pmetric.Metrics) []marker {
	var out []marker
	rms := md.ResourceMetrics()
	for i := 0; i < rms.Len(); i++ {
		sms := rms.At(i).ScopeMetrics()
		for j := 0; j < sms.Len(); j++ {
			ms := sms.At(j).Metrics()
			for k := 0; k < ms.Len(); k++ {
				dps, ok := numberPoints(ms.At(k))
				if !ok {
					continue
				}
				for d := 0; d < dps.Len(); d++ {
					if dps.At(d).Flags().NoRecordedValue() {
						out = append(out, marker{sms.At(j), ms.At(k), dps.At(d), rms.At(i).Resource().Attributes()})
					}
				}
			}
		}
	}
	return out
}

// inPlace returns the attributes of the in-place points of metric name in md
// (after ConsumeMetrics annotated it).
func inPlace(md pmetric.Metrics, name string) []map[string]any {
	var out []map[string]any
	eachPoint(md, func(n string, dp pmetric.NumberDataPoint) {
		if n == name {
			out = append(out, dp.Attributes().AsRaw())
		}
	})
	return out
}

func checkScope(t *testing.T, m marker) {
	t.Helper()
	if m.scope.SchemaUrl() != testSchema || m.scope.Scope().Name() != testScope || m.scope.Scope().Version() != testVersion ||
		!reflect.DeepEqual(m.scope.Scope().Attributes().AsRaw(), map[string]any{"library": "x"}) {
		t.Errorf("marker scope %q %q %q %v", m.scope.SchemaUrl(), m.scope.Scope().Name(), m.scope.Scope().Version(), m.scope.Scope().Attributes().AsRaw())
	}
	if !reflect.DeepEqual(m.res.AsRaw(), map[string]any{"host": "h1"}) {
		t.Errorf("marker resource %v", m.res.AsRaw())
	}
}

// A gauge goes silent: besides plausibility.missing, the output carries a
// NoRecordedValue point on the original metric, in the original scope and
// resource, with exactly the attributes of the exported in-place point
// (pass-through attributes plus verdict attributes, removed ones gone).
func TestStaleMarkerOnMissing(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.RemoveAttributes = []string{attrSeq}
	p, sink, clk := newMetrics(t, cfg)
	md := buildScoped(point{name: "g", attrs: map[string]string{"zone": "a", attrSeq: "1"}, ev: t0, v: 1})
	if err := p.ConsumeMetrics(context.Background(), md); err != nil {
		t.Fatal(err)
	}
	exported := inPlace(md, "g")
	if len(exported) != 1 {
		t.Fatalf("in-place points %v", exported)
	}
	if markers(md) != nil {
		t.Fatal("marker before Missing")
	}
	sink.Reset()
	clk.Advance(31 * time.Second)
	tickMetrics(t, p)
	var ms []marker
	missing := false
	for _, out := range sink.AllMetrics() {
		ms = append(ms, markers(out)...)
		eachPoint(out, func(name string, dp pmetric.NumberDataPoint) {
			if name == "plausibility.missing" && strAttr(dp, attrAction) == "missing" {
				missing = true
			}
		})
	}
	if !missing {
		t.Error("no plausibility.missing point")
	}
	if len(ms) != 1 {
		t.Fatalf("%d markers", len(ms))
	}
	m := ms[0]
	if m.metric.Name() != "g" || m.metric.Type() != pmetric.MetricTypeGauge {
		t.Errorf("marker metric %s %v", m.metric.Name(), m.metric.Type())
	}
	if got := m.dp.Attributes().AsRaw(); !reflect.DeepEqual(got, exported[0]) {
		t.Errorf("marker attributes %v, exported %v", got, exported[0])
	}
	if want := pcommon.NewTimestampFromTime(t0.Add(30 * time.Second)); m.dp.Timestamp() != want {
		t.Errorf("marker timestamp %v, want deadline %v", m.dp.Timestamp(), want)
	}
	checkScope(t, m)

	// The combinations are forgotten: a second tick marks nothing again.
	sink.Reset()
	clk.Advance(31 * time.Second)
	tickMetrics(t, p)
	for _, out := range sink.AllMetrics() {
		if n := len(markers(out)); n != 0 {
			t.Fatalf("%d markers on second tick", n)
		}
	}
}

// Each distinct verdict combination exported in place gets its own marker;
// repeats are deduplicated.
func TestStaleMarkerPerVerdictCombination(t *testing.T) {
	mn, mx := 0.0, 100.0
	cfg := createDefaultConfig()
	cfg.VerdictAttributes = []string{"action", "flags", "rung"}
	cfg.Metrics = []Rule{{Name: "cpu", Config: SeriesConfig{Min: &mn, Max: &mx}}}
	p, sink, clk := newMetrics(t, cfg)
	var exported []map[string]any
	for i, v := range []float64{50, 500, 60, 70} {
		md := buildScoped(point{name: "cpu", attrs: map[string]string{"zone": "a"}, ev: clk.Now(), v: v})
		if err := p.ConsumeMetrics(context.Background(), md); err != nil {
			t.Fatal(err)
		}
		exported = append(exported, inPlace(md, "cpu")...)
		if i < 3 {
			clk.Advance(10 * time.Second)
		}
	}
	if len(exported) != 4 || exported[0]["plausibility.action"] != "pass" || exported[1]["plausibility.action"] != "annotate" {
		t.Fatalf("exported %v", exported)
	}
	sink.Reset()
	clk.Advance(31 * time.Second)
	tickMetrics(t, p)
	var ms []marker
	for _, out := range sink.AllMetrics() {
		ms = append(ms, markers(out)...)
	}
	if len(ms) != 2 {
		t.Fatalf("%d markers, want 2 (pass and annotate)", len(ms))
	}
	for i, m := range ms {
		if got := m.dp.Attributes().AsRaw(); !reflect.DeepEqual(got, exported[i]) {
			t.Errorf("marker %d attributes %v, exported %v", i, got, exported[i])
		}
		checkScope(t, m)
	}
}

// A cumulative sum's marker keeps the metric's temporality and monotonicity
// and carries the epoch start.
func TestStaleMarkerCumulativeSum(t *testing.T) {
	p, sink, clk := newMetrics(t, nil)
	start := t0.Add(-time.Hour)
	md := buildScoped(point{name: "c", sum: true, start: start, ev: t0, v: 5})
	_ = p.ConsumeMetrics(context.Background(), md)
	exported := inPlace(md, "c")
	sink.Reset()
	clk.Advance(31 * time.Second)
	tickMetrics(t, p)
	var ms []marker
	for _, out := range sink.AllMetrics() {
		ms = append(ms, markers(out)...)
	}
	if len(ms) != 1 {
		t.Fatalf("%d markers", len(ms))
	}
	m := ms[0]
	if m.metric.Type() != pmetric.MetricTypeSum || !m.metric.Sum().IsMonotonic() ||
		m.metric.Sum().AggregationTemporality() != pmetric.AggregationTemporalityCumulative {
		t.Errorf("marker metric shape %v", m.metric.Type())
	}
	if m.dp.StartTimestamp() != pcommon.NewTimestampFromTime(start) {
		t.Errorf("start %v", m.dp.StartTimestamp())
	}
	if !reflect.DeepEqual(m.dp.Attributes().AsRaw(), exported[0]) {
		t.Errorf("marker attributes %v, exported %v", m.dp.Attributes().AsRaw(), exported[0])
	}
	checkScope(t, m)
}

func TestStaleMarkersOff(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.StaleMarkers = false
	p, sink, clk := newMetrics(t, cfg)
	_ = p.ConsumeMetrics(context.Background(), buildScoped(point{name: "g", ev: t0, v: 1}))
	sink.Reset()
	clk.Advance(31 * time.Second)
	tickMetrics(t, p)
	missing := false
	for _, out := range sink.AllMetrics() {
		if n := len(markers(out)); n != 0 {
			t.Fatalf("%d markers with stale_markers false", n)
		}
		eachPoint(out, func(name string, _ pmetric.NumberDataPoint) { missing = missing || name == "plausibility.missing" })
	}
	if !missing {
		t.Fatal("no plausibility.missing point")
	}
}

func TestStaleMarkersDefaultOn(t *testing.T) {
	if !createDefaultConfig().StaleMarkers {
		t.Fatal("stale_markers must default to true")
	}
}

// The per-sample bookkeeping is a fixed ring: it deduplicates, keeps the
// most recent staleSlots combinations, and never allocates.
func TestStaleSetRingNoAlloc(t *testing.T) {
	va := verdictAttrs(0x7f)
	var s staleSet
	vs := make([]core.Verdict, staleSlots+2)
	for i := range vs {
		vs[i] = core.Verdict{Action: core.ActionPass, LagMs: uint32(i), FormatVersion: 9}
	}
	for _, v := range vs {
		s.add(va.key(&v))
		s.add(va.key(&v))
	}
	if s.n != staleSlots {
		t.Fatalf("n %d", s.n)
	}
	seen := map[uint32]bool{}
	for i := 0; i < staleSlots; i++ {
		if s.v[i].FormatVersion != 0 {
			t.Error("unwritten field kept in key")
		}
		seen[s.v[i].LagMs] = true
	}
	for i := 2; i < len(vs); i++ {
		if !seen[uint32(i)] {
			t.Errorf("recent combination %d evicted: %v", i, s.v)
		}
	}
	v := vs[0]
	if a := testing.AllocsPerRun(1000, func() {
		v.LagMs++
		s.add(va.key(&v))
	}); a != 0 {
		t.Fatalf("staleSet.add allocates %v per sample", a)
	}
}
