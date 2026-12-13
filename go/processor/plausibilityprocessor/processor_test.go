package plausibilityprocessor

import (
	"context"
	"sync"
	"testing"
	"time"

	"go.opentelemetry.io/collector/component"
	"go.opentelemetry.io/collector/confmap"
	"go.opentelemetry.io/collector/consumer/consumertest"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/processor"
	"go.opentelemetry.io/collector/processor/processortest"

	"github.com/adrianco/plausibility/go/core"
)

var lastMetrics *metricsProcessor

func init() { onNewMetrics = func(p *metricsProcessor) { lastMetrics = p } }

type fakeClock struct {
	mu sync.Mutex
	t  time.Time
}

func (c *fakeClock) Now() time.Time {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.t
}

func (c *fakeClock) Advance(d time.Duration) {
	c.mu.Lock()
	c.t = c.t.Add(d)
	c.mu.Unlock()
}

var t0 = time.Unix(1_796_860_800, 0)

func newMetrics(t *testing.T, cfg *Config) (processor.Metrics, *consumertest.MetricsSink, *fakeClock) {
	t.Helper()
	clk := &fakeClock{t: t0}
	sink := new(consumertest.MetricsSink)
	f := newFactory(clk)
	if cfg == nil {
		cfg = f.CreateDefaultConfig().(*Config)
	}
	cfg.TickInterval = time.Hour // tests drive ticks directly
	if err := cfg.Validate(); err != nil {
		t.Fatal(err)
	}
	p, err := f.CreateMetrics(context.Background(), processortest.NewNopSettings(componentType), cfg, sink)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Start(context.Background(), nil); err != nil {
		t.Fatal(err)
	}
	return p, sink, clk
}

type point struct {
	name  string
	attrs map[string]string
	ev    time.Time
	start time.Time
	v     float64
	sum   bool
}

func build(res map[string]string, pts ...point) pmetric.Metrics {
	md := pmetric.NewMetrics()
	rm := md.ResourceMetrics().AppendEmpty()
	for k, v := range res {
		rm.Resource().Attributes().PutStr(k, v)
	}
	sm := rm.ScopeMetrics().AppendEmpty()
	for _, p := range pts {
		m := sm.Metrics().AppendEmpty()
		m.SetName(p.name)
		var dp pmetric.NumberDataPoint
		if p.sum {
			s := m.SetEmptySum()
			s.SetIsMonotonic(true)
			s.SetAggregationTemporality(pmetric.AggregationTemporalityCumulative)
			dp = s.DataPoints().AppendEmpty()
			dp.SetStartTimestamp(pcommon.NewTimestampFromTime(p.start))
		} else {
			dp = m.SetEmptyGauge().DataPoints().AppendEmpty()
		}
		for k, v := range p.attrs {
			dp.Attributes().PutStr(k, v)
		}
		dp.SetTimestamp(pcommon.NewTimestampFromTime(p.ev))
		dp.SetDoubleValue(p.v)
	}
	return md
}

func eachPoint(md pmetric.Metrics, fn func(name string, dp pmetric.NumberDataPoint)) {
	rms := md.ResourceMetrics()
	for i := 0; i < rms.Len(); i++ {
		sms := rms.At(i).ScopeMetrics()
		for j := 0; j < sms.Len(); j++ {
			ms := sms.At(j).Metrics()
			for k := 0; k < ms.Len(); k++ {
				m := ms.At(k)
				var dps pmetric.NumberDataPointSlice
				switch m.Type() {
				case pmetric.MetricTypeGauge:
					dps = m.Gauge().DataPoints()
				case pmetric.MetricTypeSum:
					dps = m.Sum().DataPoints()
				default:
					continue
				}
				for d := 0; d < dps.Len(); d++ {
					fn(m.Name(), dps.At(d))
				}
			}
		}
	}
}

func intAttr(t *testing.T, dp pmetric.NumberDataPoint, k string) int64 {
	t.Helper()
	v, ok := dp.Attributes().Get(k)
	if !ok {
		t.Fatalf("attribute %s missing on %v", k, dp.Attributes().AsRaw())
	}
	return v.Int()
}

func strAttr(dp pmetric.NumberDataPoint, k string) string {
	v, ok := dp.Attributes().Get(k)
	if !ok {
		return ""
	}
	return v.AsString()
}

func TestSeriesIDMatchesSimulator(t *testing.T) {
	if fnvString(fnvOffset, "a") != 0xaf63dc4c8601ec8c || fnvString(fnvOffset, "foobar") != 0x85944171f73967e8 {
		t.Fatal("fnv")
	}
	// From out/clean-run-1/truth.jsonl: api.requests_total in zone a, hashed
	// by the simulator as series_id(name, [("zone", "a")]).
	m := pcommon.NewMap()
	m.PutStr("zone", "a")
	m.PutStr("plausibility.seq", "7") // excluded
	if got := SeriesID("api.requests_total", m); got != 1885401881267956645 {
		t.Fatalf("series id %d", got)
	}
	// From out/messy-clean-1: series_id(name, [("zone","a"),("pod","api-a-3c750")]).
	m.PutStr("pod", "api-a-3c750")
	if got := SeriesID("api.pod.cpu_pct", m); got != 2902542030309760983 {
		t.Fatalf("pod series id %d", got)
	}
}

func TestConfigUnmarshalAndValidate(t *testing.T) {
	cm := confmap.NewFromStringMap(map[string]any{
		"max_series":    1000,
		"tick_interval": "2s",
		"default":       map[string]any{"expected_interval": "15s", "budget": 50},
		"metrics": []any{
			map[string]any{"name": "cpu", "config": map[string]any{"min": 0, "max": 100, "max_step": 50}},
			map[string]any{"name_regex": "http\\..*", "attributes": map[string]any{"zone": "a"}, "config": map[string]any{"kind": "gauge"}},
		},
		"logs": map[string]any{"emit_missing": true},
		"cold": map[string]any{"endpoint": "127.0.0.1:4319", "batch_interval": "2s", "ring_batches": 8},
	})
	cfg := createDefaultConfig()
	if err := cm.Unmarshal(cfg); err != nil {
		t.Fatal(err)
	}
	if err := cfg.Validate(); err != nil {
		t.Fatal(err)
	}
	if cfg.TickInterval != 2*time.Second || *cfg.Default.Budget != 50 || *cfg.Metrics[0].Config.Max != 100 || !cfg.Logs.EmitMissing ||
		cfg.Cold.Endpoint != "127.0.0.1:4319" || cfg.Cold.BatchInterval != 2*time.Second || cfg.Cold.RingBatches != 8 {
		t.Fatalf("%+v", cfg)
	}
	bad := createDefaultConfig()
	mx, mn := 1.0, 2.0
	bad.Metrics = []Rule{{Name: "x", Config: SeriesConfig{Min: &mn, Max: &mx}}}
	if bad.Validate() == nil {
		t.Fatal("min > max accepted")
	}
	bad = createDefaultConfig()
	bad.Metrics = []Rule{{Name: "x", NameRegex: "y"}}
	if bad.Validate() == nil {
		t.Fatal("name and name_regex accepted")
	}
}

func TestPassAndAnnotate(t *testing.T) {
	mn, mx := 0.0, 100.0
	cfg := createDefaultConfig()
	cfg.Metrics = []Rule{{Name: "cpu", Config: SeriesConfig{Min: &mn, Max: &mx}}}
	p, _, _ := newMetrics(t, cfg)
	md := build(map[string]string{"service.name": "api"},
		point{name: "cpu", attrs: map[string]string{"zone": "a"}, ev: t0.Add(-time.Millisecond), v: 50},
		point{name: "cpu", attrs: map[string]string{"zone": "b"}, ev: t0.Add(-time.Millisecond), v: 500},
		point{name: "mem", ev: t0.Add(-3 * time.Millisecond), v: 500})
	if err := p.ConsumeMetrics(context.Background(), md); err != nil {
		t.Fatal(err)
	}
	var got []string
	eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
		got = append(got, name+":"+strAttr(dp, attrAction))
		if strAttr(dp, "zone") == "b" && intAttr(t, dp, attrFlags) != int64(core.FlagOverflow) {
			t.Errorf("cpu 500 flags %d", intAttr(t, dp, attrFlags))
		}
		if name == "mem" && intAttr(t, dp, attrLagMs) != 3 {
			t.Errorf("lag %d", intAttr(t, dp, attrLagMs))
		}
		if intAttr(t, dp, attrThresholdVersion) != 1 || strAttr(dp, attrRung) != "pass" {
			t.Errorf("verdict attrs %v", dp.Attributes().AsRaw())
		}
	})
	if len(got) != 3 || got[0] != "cpu:pass" || got[1] != "cpu:annotate" || got[2] != "mem:pass" {
		t.Fatalf("%v", got)
	}
}

// A burst over budget climbs to dedup: identical values are removed from the
// output and come back as one run point with plausibility.count, so every
// sample stays accounted for.
func TestDedupRunAccounting(t *testing.T) {
	b := uint32(5)
	cfg := createDefaultConfig()
	cfg.Default.Budget = &b
	p, sink, clk := newMetrics(t, cfg)
	total := int64(0)
	account := func(md pmetric.Metrics) {
		eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
			if name == "q" {
				total += 1 + intAttr(t, dp, attrSuppressed)
			}
		})
	}
	sent := 0
	for i := 0; i < 15; i++ {
		clk.Advance(10 * time.Millisecond)
		md := build(nil, point{name: "q", ev: clk.Now(), v: 3})
		sent++
		if err := p.ConsumeMetrics(context.Background(), md); err != nil {
			t.Fatal(err)
		}
	}
	for _, md := range sink.AllMetrics() {
		account(md)
	}
	if total >= int64(sent) {
		t.Fatalf("nothing deduplicated: %d of %d", total, sent)
	}
	sink.Reset()
	if err := p.Shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
	var run pmetric.NumberDataPoint
	for _, md := range sink.AllMetrics() {
		account(md)
		eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) { run = dp })
	}
	if total != int64(sent) {
		t.Fatalf("accounted %d of %d", total, sent)
	}
	if strAttr(run, attrAction) != "dedup" || intAttr(t, run, attrCount) != 10 || intAttr(t, run, attrFlags)&int64(core.FlagSummarised) == 0 {
		t.Fatalf("run %v", run.Attributes().AsRaw())
	}
}

func TestMissingOnTick(t *testing.T) {
	p, sink, clk := newMetrics(t, nil)
	md := build(map[string]string{"host": "h1"}, point{name: "g", attrs: map[string]string{"zone": "a"}, ev: t0, v: 1})
	_ = p.ConsumeMetrics(context.Background(), md)
	sink.Reset()
	clk.Advance(31 * time.Second) // default deadline 3 x 10 s
	tickMetrics(t, p)
	var found bool
	for _, md := range sink.AllMetrics() {
		eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
			if name == "plausibility.missing" && strAttr(dp, attrMetricName) == "g" && strAttr(dp, "zone") == "a" &&
				strAttr(dp, attrAction) == "missing" && intAttr(t, dp, attrFlags) == int64(core.FlagMissing) {
				found = true
			}
		})
		if md.ResourceMetrics().Len() > 0 {
			if v, _ := md.ResourceMetrics().At(0).Resource().Attributes().Get("host"); v.Str() != "h1" {
				t.Error("resource attributes not carried")
			}
		}
	}
	if !found {
		t.Fatal("no plausibility.missing point")
	}
}

// tickMetrics invokes the processor's tick through the test registry.
func tickMetrics(t *testing.T, p processor.Metrics) {
	t.Helper()
	mp := lastMetrics
	if mp == nil {
		t.Fatal("no metrics processor")
	}
	mp.tick(context.Background())
}

func TestPanicPassesUnchecked(t *testing.T) {
	p, _, _ := newMetrics(t, nil)
	testHookObserve = func(s *core.Sample) {
		if s.Value == 13 {
			panic("injected")
		}
	}
	defer func() { testHookObserve = nil }()
	md := build(nil, point{name: "a", ev: t0, v: 1}, point{name: "b", ev: t0, v: 13}, point{name: "c", ev: t0, v: 2})
	if err := p.ConsumeMetrics(context.Background(), md); err != nil {
		t.Fatal(err)
	}
	n := 0
	eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
		n++
		if name == "b" && intAttr(t, dp, attrFlags) != int64(core.FlagUnchecked) {
			t.Errorf("b flags %d", intAttr(t, dp, attrFlags))
		}
		if name != "b" && strAttr(dp, attrAction) != "pass" {
			t.Errorf("%s %v", name, dp.Attributes().AsRaw())
		}
	})
	if n != 3 || lastMetrics.eng.panics != 0 { // panics flushed to telemetry
		t.Fatalf("%d points", n)
	}
}

func TestCounterRestartEpoch(t *testing.T) {
	p, _, _ := newMetrics(t, nil)
	start1, start2 := t0.Add(-time.Hour), t0.Add(-2500*time.Millisecond)
	flags := []int64{}
	for i, c := range []struct {
		start time.Time
		v     float64
	}{{start1, 100}, {start1, 110}, {start2, 2}, {start2, 4}} {
		md := build(nil, point{name: "requests", sum: true, start: c.start, ev: t0.Add(time.Duration(i-5) * time.Second), v: c.v})
		_ = p.ConsumeMetrics(context.Background(), md)
		eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) { flags = append(flags, intAttr(t, dp, attrFlags)) })
	}
	for i, f := range flags {
		if f != 0 {
			t.Fatalf("point %d flags %d (restart must not be OVERFLOW)", i, f)
		}
	}
	// Without a declared restart the decrease is OVERFLOW.
	md := build(nil, point{name: "requests", sum: true, start: start2, ev: t0, v: 1})
	_ = p.ConsumeMetrics(context.Background(), md)
	eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
		if intAttr(t, dp, attrFlags) != int64(core.FlagOverflow) {
			t.Fatalf("flags %d", intAttr(t, dp, attrFlags))
		}
	})
}

func TestCardinalityCapUnchecked(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.MaxSeries = 2
	p, _, _ := newMetrics(t, cfg)
	md := build(nil, point{name: "a", ev: t0, v: 1}, point{name: "b", ev: t0, v: 1}, point{name: "c", ev: t0, v: 1})
	_ = p.ConsumeMetrics(context.Background(), md)
	eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
		if name == "c" && intAttr(t, dp, attrFlags) != int64(core.FlagUnchecked) {
			t.Fatalf("c flags %d", intAttr(t, dp, attrFlags))
		}
	})
	if len(lastMetrics.meta) != 2 {
		t.Fatalf("metadata kept for overflow series: %d", len(lastMetrics.meta))
	}
}

func TestRetireOnStalenessMarkerAndRetention(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.RetentionFactor = 2
	p, sink, clk := newMetrics(t, cfg)
	cfg.TickInterval = time.Second // sweep period (the ticker itself is not running in tests)
	md := build(nil, point{name: "a", ev: t0, v: 1}, point{name: "b", ev: t0, v: 1})
	_ = p.ConsumeMetrics(context.Background(), md)
	mp := lastMetrics
	// Prometheus-style staleness marker for "a".
	md = build(nil, point{name: "a", ev: t0, v: 0})
	md.ResourceMetrics().At(0).ScopeMetrics().At(0).Metrics().At(0).Gauge().DataPoints().At(0).
		SetFlags(pmetric.DefaultDataPointFlags.WithNoRecordedValue(true))
	_ = p.ConsumeMetrics(context.Background(), md)
	if len(mp.meta) != 1 || mp.eng.f.Stats().SeriesCount != 1 {
		t.Fatalf("a not retired: %d", len(mp.meta))
	}
	// "b" goes silent: Missing at 30 s, retired after 2 x 30 s.
	sink.Reset()
	clk.Advance(61 * time.Second)
	mp.tick(context.Background())
	if mp.eng.f.Stats().SeriesCount != 0 || len(mp.meta) != 0 {
		t.Fatalf("b not retired: %+v", mp.eng.f.Stats())
	}
}

func TestClassRuleWithAttributes(t *testing.T) {
	mx := 10.0
	cfg := createDefaultConfig()
	cfg.Metrics = []Rule{{NameRegex: "lat.*", Attributes: map[string]string{"tier": "gold"}, Config: SeriesConfig{Max: &mx}}}
	p, _, _ := newMetrics(t, cfg)
	md := build(map[string]string{"tier": "gold"}, point{name: "latency", ev: t0, v: 50})
	md2 := build(map[string]string{"tier": "silver"}, point{name: "latency", ev: t0, v: 50})
	_ = p.ConsumeMetrics(context.Background(), md)
	_ = p.ConsumeMetrics(context.Background(), md2)
	eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
		if intAttr(t, dp, attrFlags) != int64(core.FlagOverflow) {
			t.Fatalf("gold flags %d", intAttr(t, dp, attrFlags))
		}
	})
	eachPoint(md2, func(_ string, dp pmetric.NumberDataPoint) {
		if intAttr(t, dp, attrFlags) != 0 {
			t.Fatalf("silver flags %d", intAttr(t, dp, attrFlags))
		}
	})
}

func TestSummaryRecord(t *testing.T) {
	b := uint32(2)
	cfg := createDefaultConfig()
	cfg.Default.Budget = &b
	p, sink, clk := newMetrics(t, cfg)
	for i := 0; i < 20; i++ { // > 4 x budget in one window: summarise
		clk.Advance(time.Millisecond)
		_ = p.ConsumeMetrics(context.Background(), build(nil, point{name: "s", ev: clk.Now(), v: float64(i)}))
	}
	_ = p.Shutdown(context.Background())
	var sum pmetric.SummaryDataPoint
	found := false
	for _, md := range sink.AllMetrics() {
		rms := md.ResourceMetrics()
		for i := 0; i < rms.Len(); i++ {
			ms := rms.At(i).ScopeMetrics().At(0).Metrics()
			for k := 0; k < ms.Len(); k++ {
				if ms.At(k).Name() == "plausibility.summary" {
					sum = ms.At(k).Summary().DataPoints().At(0)
					found = true
				}
			}
		}
	}
	if !found || sum.Count() == 0 || sum.QuantileValues().Len() != 5 {
		t.Fatal("no summary point")
	}
	q := sum.QuantileValues()
	if q.At(0).Value() > q.At(2).Value() || q.At(4).Value() != 19 {
		t.Fatalf("quantiles %v %v", q.At(0).Value(), q.At(4).Value())
	}
}

func TestSimulatorAttributes(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.UseArrivalAttribute = true
	p, _, _ := newMetrics(t, cfg)
	md := build(nil, point{name: "x", ev: t0, v: 1})
	dp := md.ResourceMetrics().At(0).ScopeMetrics().At(0).Metrics().At(0).Gauge().DataPoints().At(0)
	dp.Attributes().PutStr(attrSeriesID, "1234")
	dp.Attributes().PutInt(attrSeq, 9)
	dp.Attributes().PutInt(attrArrival, t0.Add(2500*time.Millisecond).UnixNano())
	_ = p.ConsumeMetrics(context.Background(), md)
	if _, ok := lastMetrics.meta[1234]; !ok {
		t.Fatal("explicit series id not used")
	}
	if intAttr(t, dp, attrLagMs) != 2500 || intAttr(t, dp, attrFlags) != 0 {
		t.Fatalf("%v", dp.Attributes().AsRaw())
	}
}

func TestLogsDedup(t *testing.T) {
	clk := &fakeClock{t: t0}
	sink := new(consumertest.LogsSink)
	f := newFactory(clk)
	cfg := f.CreateDefaultConfig().(*Config)
	b := uint32(3)
	cfg.Logs.Config.Budget = &b
	cfg.TickInterval = time.Hour
	p, err := f.CreateLogs(context.Background(), processortest.NewNopSettings(componentType), cfg, sink)
	if err != nil {
		t.Fatal(err)
	}
	_ = p.Start(context.Background(), nil)
	kept := 0
	for i := 0; i < 10; i++ {
		clk.Advance(time.Millisecond)
		ld := plog.NewLogs()
		rl := ld.ResourceLogs().AppendEmpty()
		rl.Resource().Attributes().PutStr("service.name", "api")
		lr := rl.ScopeLogs().AppendEmpty().LogRecords().AppendEmpty()
		lr.Body().SetStr("user " + string(rune('0'+i)) + " timed out")
		lr.SetSeverityNumber(plog.SeverityNumberWarn)
		lr.SetTimestamp(pcommon.NewTimestampFromTime(clk.Now()))
		_ = p.ConsumeLogs(context.Background(), ld)
	}
	for _, ld := range sink.AllLogs() {
		kept += ld.LogRecordCount()
	}
	sink.Reset()
	_ = p.Shutdown(context.Background())
	var run plog.LogRecord
	n := 0
	for _, ld := range sink.AllLogs() {
		n += ld.LogRecordCount()
		run = ld.ResourceLogs().At(0).ScopeLogs().At(0).LogRecords().At(0)
	}
	if kept != 3 || n != 1 {
		t.Fatalf("kept %d, flushed %d", kept, n)
	}
	c, _ := run.Attributes().Get(attrCount)
	tpl, _ := run.Attributes().Get("log.template")
	if c.Int() != 7 || tpl.Str() != "user * timed out" {
		t.Fatalf("%v", run.Attributes().AsRaw())
	}
}

func TestVerdictAttributesSubset(t *testing.T) {
	cfg := createDefaultConfig()
	cfg.VerdictAttributes = []string{"confidence", "plausibility.flags"}
	p, _, _ := newMetrics(t, cfg)
	md := build(nil, point{name: "a", ev: t0, v: 1})
	_ = p.ConsumeMetrics(context.Background(), md)
	eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
		if dp.Attributes().Len() != 2 {
			t.Fatalf("%v", dp.Attributes().AsRaw())
		}
	})
	cfg.VerdictAttributes = []string{"bogus"}
	if cfg.Validate() == nil {
		t.Fatal("unknown attribute accepted")
	}
}

func TestFactory(t *testing.T) {
	f := NewFactory()
	if f.Type() != component.MustNewType("plausibility") {
		t.Fatal("type")
	}
	if err := f.CreateDefaultConfig().(*Config).Validate(); err != nil {
		t.Fatal(err)
	}
}
