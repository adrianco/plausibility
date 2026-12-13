package plausibilityprocessor

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"sort"
	"strings"
	"sync"
	"testing"
	"time"

	"go.opentelemetry.io/collector/consumer/consumertest"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/processor/processortest"

	"github.com/adrianco/plausibility/go/core"
	"github.com/adrianco/plausibility/go/internal/corpus"
	"github.com/adrianco/plausibility/go/processor/coldpb"
)

// drainText is a reply's drain exposition as the Rust cold path writes it
// (crates/plausibility-memory/src/drain.rs, exposition).
const drainText = `# HELP plausibility_drain_active 1 while a declared drain (shift_traffic, scale to zero) of the component instance is open.
# TYPE plausibility_drain_active gauge
plausibility_drain_active{component="fraud",zone="c"} 1
plausibility_drain_active{component="api",zone="a"} 0
# HELP plausibility_drain_overdue 1 while an open drain is past its declared restore deadline.
# TYPE plausibility_drain_overdue gauge
plausibility_drain_overdue{component="fraud",zone="c"} 1
plausibility_drain_overdue{component="api",zone="a"} 0
`

func TestParseDrainExposition(t *testing.T) {
	g := parseDrainExposition([]byte(drainText + "other_metric{a=\"b\"} 3\nplausibility_drain_active{component=\"q\\\"x\",zone=\"b\"} 1\nplausibility_drain_active{broken 1\n"))
	want := []drainGauge{
		{drainActive, "fraud", "c", 1}, {drainActive, "api", "a", 0},
		{drainOverdue, "fraud", "c", 1}, {drainOverdue, "api", "a", 0},
		{drainActive, `q"x`, "b", 1},
	}
	if fmt.Sprint(g) != fmt.Sprint(want) {
		t.Fatalf("got %v\nwant %v", g, want)
	}
}

// scriptedCold is an in-process cold path that publishes the host table
// back (newer version, cold_enabled, every declared series valid) with a
// clusters map assigning each log template it was sent to a cluster (one
// per distinct first word), and the drain exposition drain on every reply.
type scriptedCold struct {
	coldpb.UnimplementedColdPathServer
	mu       sync.Mutex
	reqs     []*coldpb.BatchRequest
	base     *core.TableSpec
	declared map[uint64]bool
	clusters map[uint64]int
	words    map[string]int
	drain    string
}

func (f *scriptedCold) Batch(_ context.Context, req *coldpb.BatchRequest) (*coldpb.BatchResponse, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.reqs = append(f.reqs, req)
	if f.declared == nil {
		f.declared, f.clusters, f.words = map[uint64]bool{}, map[uint64]int{}, map[string]int{}
	}
	for _, b := range req.Batches {
		if len(b.BaseTable) > 0 {
			spec, err := corpus.ParseConfig(b.BaseTable)
			if err != nil {
				return nil, err
			}
			f.base = &spec
		}
		sc := bufio.NewScanner(bytes.NewReader(b.Context))
		for sc.Scan() {
			var l struct {
				Kind   string `json:"kind"`
				Series string `json:"series"`
				Body   string `json:"body"`
			}
			if err := json.Unmarshal(sc.Bytes(), &l); err != nil {
				return nil, err
			}
			var id uint64
			fmt.Sscan(l.Series, &id)
			switch l.Kind {
			case "series":
				f.declared[id] = true
			case "log":
				w := strings.Fields(l.Body)[0]
				if _, ok := f.words[w]; !ok {
					f.words[w] = len(f.words)
				}
				f.clusters[id] = f.words[w]
			}
		}
	}
	resp := &coldpb.BatchResponse{DrainExposition: []byte(f.drain)}
	if f.base == nil {
		resp.NeedBase = true
		return resp, nil
	}
	f.base.Version++
	t := *f.base
	t.ColdEnabled = true
	t.Series = map[uint64]core.SeriesEntry{}
	for id := range f.declared {
		e := t.Default
		e.ColdValidUntilNs = 1 << 62
		t.Series[id] = e
	}
	line := corpus.AppendConfig(nil, &t)
	if len(f.clusters) > 0 {
		// corpus does not write the optional clusters map: splice it in.
		var parts []string
		for id, c := range f.clusters {
			parts = append(parts, fmt.Sprintf(`"%d":%d`, id, c))
		}
		sort.Strings(parts)
		line = bytes.TrimRight(line, "\n")
		line = append(line[:len(line)-1], []byte(`,"clusters":{`+strings.Join(parts, ",")+`}}`)...)
	}
	resp.Table, resp.Version = line, uint32(t.Version)
	return resp, nil
}

// TestColdDrainGauges: the drain gauges of a cold-path reply are appended
// to the metrics output once per reply, as gauges plausibility_drain_active
// and plausibility_drain_overdue (component, zone) on a resource with
// service.name plausibility.
func TestColdDrainGauges(t *testing.T) {
	f := &scriptedCold{drain: drainText}
	cfg := createDefaultConfig()
	cfg.Cold.Endpoint = startFakeCold(t, f)
	p, _, clk := newMetrics(t, cfg)
	mp := lastMetrics
	feed := func() pmetric.Metrics {
		md := build(nil, point{name: "a", ev: clk.Now(), v: 1})
		if err := p.ConsumeMetrics(context.Background(), md); err != nil {
			t.Fatal(err)
		}
		return md
	}
	drainPoints := func(md pmetric.Metrics) map[string]float64 {
		got := map[string]float64{}
		rms := md.ResourceMetrics()
		for i := 0; i < rms.Len(); i++ {
			rm := rms.At(i)
			svc, _ := rm.Resource().Attributes().Get("service.name")
			ms := rm.ScopeMetrics().At(0).Metrics()
			for k := 0; k < ms.Len(); k++ {
				m := ms.At(k)
				if !strings.HasPrefix(m.Name(), "plausibility_drain_") {
					continue
				}
				if svc.Str() != "plausibility" || m.Type() != pmetric.MetricTypeGauge || m.Unit() != "" {
					t.Fatalf("%s: service.name %q, type %v, unit %q", m.Name(), svc.Str(), m.Type(), m.Unit())
				}
				dps := m.Gauge().DataPoints()
				for d := 0; d < dps.Len(); d++ {
					dp := dps.At(d)
					c, _ := dp.Attributes().Get("component")
					z, _ := dp.Attributes().Get("zone")
					if dp.Attributes().Len() != 2 || dp.Timestamp() == 0 {
						t.Fatalf("point %v at %d", dp.Attributes().AsRaw(), dp.Timestamp())
					}
					got[fmt.Sprintf("%s{%s,%s}", m.Name(), c.Str(), z.Str())] = dp.DoubleValue()
				}
			}
		}
		return got
	}
	for i := 0; i < 3; i++ {
		if g := drainPoints(feed()); len(g) != 0 {
			t.Fatalf("drain gauges before any reply: %v", g)
		}
		clk.Advance(time.Second)
	}
	mp.cold.waitIdle()
	got := drainPoints(feed())
	want := map[string]float64{
		"plausibility_drain_active{fraud,c}": 1, "plausibility_drain_active{api,a}": 0,
		"plausibility_drain_overdue{fraud,c}": 1, "plausibility_drain_overdue{api,a}": 0,
	}
	if fmt.Sprint(got) != fmt.Sprint(want) {
		t.Fatalf("drain gauges %v, want %v", got, want)
	}
	// Once per reply: no new reply, no new points.
	if g := drainPoints(feed()); len(g) != 0 {
		t.Fatalf("drain gauges repeated without a new reply: %v", g)
	}
	// A tick forwards them too.
	clk.Advance(time.Second)
	feed()
	mp.cold.waitIdle()
	sink := new(consumertest.MetricsSink)
	mp.next = sink
	mp.tick(context.Background())
	n := 0
	for _, md := range sink.AllMetrics() {
		n += len(drainPoints(md))
	}
	if n != 4 {
		t.Fatalf("tick forwarded %d drain points, want 4", n)
	}
	if err := p.Shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
}

var lastLogs *logsProcessor

func init() { onNewLogs = func(p *logsProcessor) { lastLogs = p } }

// TestColdLogsClient: with cold.endpoint set the logs pipeline has its own
// client (pipeline "logs"): it ships its output records, the logs host
// table, and for each new series a "series" and a "log" context line with
// its template, and installs the table the cold path publishes, clusters
// map included, in the logs engine.
func TestColdLogsClient(t *testing.T) {
	f := &scriptedCold{drain: drainText}
	clk := &fakeClock{t: t0}
	sink := new(consumertest.LogsSink)
	cfg := createDefaultConfig()
	cfg.TickInterval = time.Hour
	cfg.Cold.Endpoint = startFakeCold(t, f)
	p, err := newFactory(clk).CreateLogs(context.Background(), processortest.NewNopSettings(componentType), cfg, sink)
	if err != nil {
		t.Fatal(err)
	}
	lp := lastLogs
	if lp.cold == nil {
		t.Fatal("no cold client for the logs pipeline")
	}
	if err := p.Start(context.Background(), nil); err != nil {
		t.Fatal(err)
	}
	bodies := []string{"upstream timeout after 30 ms calling fraud", "upstream timeout after 5 ms calling fraud retry 2", "request failed with status 503"}
	feed := func() plog.Logs {
		ld := plog.NewLogs()
		rl := ld.ResourceLogs().AppendEmpty()
		rl.Resource().Attributes().PutStr("service.name", "api")
		rl.Resource().Attributes().PutStr("zone", "a")
		for _, b := range bodies {
			lr := rl.ScopeLogs().AppendEmpty().LogRecords().AppendEmpty()
			lr.Body().SetStr(b)
			lr.SetSeverityNumber(plog.SeverityNumberWarn)
			lr.SetSeverityText("WARN")
			lr.SetTimestamp(pcommon.NewTimestampFromTime(clk.Now()))
		}
		if err := p.ConsumeLogs(context.Background(), ld); err != nil {
			t.Fatal(err)
		}
		return ld
	}
	for i := 0; i < 3; i++ {
		feed()
		clk.Advance(time.Second)
	}
	lp.cold.waitIdle()
	last := feed()
	lp.cold.waitIdle()
	st := &lp.cold.stats
	if st.tables.Load() == 0 || st.rejected.Load() != 0 || st.errors.Load() != 0 {
		t.Fatalf("tables %d, rejected %d, errors %d", st.tables.Load(), st.rejected.Load(), st.errors.Load())
	}
	lp.eng.mu.Lock()
	ver, cold := lp.eng.table.Version(), lp.eng.table.ColdEnabled()
	lp.eng.mu.Unlock()
	if ver < 2 || !cold {
		t.Fatalf("logs engine table version %d, cold_enabled %v", ver, cold)
	}
	if n := st.clusters.Load(); n != 3 {
		t.Fatalf("installed table has %d clustered series, want 3", n)
	}
	f.mu.Lock()
	var series, logs, classes, records, base int
	var templates []string
	for _, r := range f.reqs {
		if r.Pipeline != "logs" {
			t.Errorf("pipeline %q", r.Pipeline)
		}
		for _, b := range r.Batches {
			if len(b.BaseTable) > 0 {
				base++
			}
			classes += len(b.Classes)
			records += strings.Count(string(b.Records), "\n")
			sc := bufio.NewScanner(bytes.NewReader(b.Context))
			for sc.Scan() {
				var l map[string]any
				_ = json.Unmarshal(sc.Bytes(), &l)
				switch l["kind"] {
				case "series":
					series++
					if l["signal"] != "log" || l["component"] != "api" || l["zone"] != "a" || l["metric_kind"] != "delta" {
						t.Errorf("series line %s", sc.Bytes())
					}
				case "log":
					logs++
					templates = append(templates, l["body"].(string))
				}
			}
		}
	}
	clusters := len(f.words)
	f.mu.Unlock()
	sort.Strings(templates)
	if base != 1 || series != 3 || logs != 3 || classes != 3 || records == 0 || clusters != 2 {
		t.Errorf("base %d, series %d, log %d, classes %d, records %d, clusters %d", base, series, logs, classes, records, clusters)
	}
	if want := []string{"request failed with status *", "upstream timeout after * ms calling fraud", "upstream timeout after * ms calling fraud retry *"}; fmt.Sprint(templates) != fmt.Sprint(want) {
		t.Errorf("templates %q", templates)
	}
	// The declared series are valid in the cold table: no UNCHECKED.
	lrs := last.ResourceLogs().At(0).ScopeLogs()
	for i := 0; i < lrs.Len(); i++ {
		for k := 0; k < lrs.At(i).LogRecords().Len(); k++ {
			v, ok := lrs.At(i).LogRecords().At(k).Attributes().Get(attrFlags)
			if !ok || uint16(v.Int())&core.FlagUnchecked != 0 {
				t.Errorf("log record flags %v (present %v)", v.AsRaw(), ok)
			}
		}
	}
	if err := p.Shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
}
