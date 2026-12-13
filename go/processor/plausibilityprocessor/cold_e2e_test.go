package plausibilityprocessor

import (
	"bufio"
	"context"
	"encoding/json"
	"math"
	"os"
	"sort"
	"strconv"
	"strings"
	"testing"
	"time"

	"go.opentelemetry.io/collector/consumer/consumertest"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/processor/processortest"

	"github.com/adrianco/plausibility/go/core"
)

// TestColdGRPCEndToEnd replays a simulator scenario through the processor
// with the cold path in the loop over gRPC: the Rust plausibility-cold-grpc
// at PLAUSIBILITY_COLD_ENDPOINT, started with the scenario's truth.jsonl and
// the simulator's epoch. PLAUSIBILITY_COLD_DIR holds otlp.jsonl and
// input.jsonl. scripts/cold-grpc-e2e.sh sets this up (single-zeroed, seed 1)
// and runs it. The replay waits for each micro-batch's reply before the next
// OTLP request, so tables arrive at the stream time they would in-process.
// It checks that the cold path's flag (PLAUSIBILITY_COLD_FLAG, default
// ZEROED; "none" to skip) reaches the hot path's verdicts, with no failed
// calls and no rejected tables. Drain gauges (drain.go):
// PLAUSIBILITY_COLD_DRAIN lists component/zone/start_s/end_s (scenario
// seconds, space-separated) for which plausibility_drain_active = 1 points
// must appear, all within [start_s, end_s + 2]; PLAUSIBILITY_COLD_OVERDUE
// lists component/zone/from_s for which plausibility_drain_overdue = 1
// points must appear, none before from_s.
func TestColdGRPCEndToEnd(t *testing.T) {
	dir, endpoint := os.Getenv("PLAUSIBILITY_COLD_DIR"), os.Getenv("PLAUSIBILITY_COLD_ENDPOINT")
	if dir == "" || endpoint == "" {
		t.Skip("PLAUSIBILITY_COLD_DIR and PLAUSIBILITY_COLD_ENDPOINT not set (scripts/cold-grpc-e2e.sh)")
	}
	flagName := os.Getenv("PLAUSIBILITY_COLD_FLAG")
	if flagName == "" {
		flagName = "ZEROED"
	}
	var want uint16
	for b, n := range core.FlagNames {
		if strings.EqualFold(n, flagName) {
			want = 1 << b
		}
	}
	if want == 0 && flagName != "none" {
		t.Fatalf("unknown flag %q", flagName)
	}
	sink := new(consumertest.MetricsSink)
	cfg := createDefaultConfig()
	cfg.MaxSeries = 1 << 20
	cfg.RetentionFactor = 0
	cfg.UseArrivalAttribute = true
	cfg.ThresholdTableFile = dir + "/input.jsonl"
	cfg.TickInterval = 1 << 62
	cfg.Cold.Endpoint = endpoint
	p, err := newFactory(&fakeClock{t: t0}).CreateMetrics(context.Background(), processortest.NewNopSettings(componentType), cfg, sink)
	if err != nil {
		t.Fatal(err)
	}
	mp := lastMetrics
	if err := p.Start(context.Background(), nil); err != nil {
		t.Fatal(err)
	}
	in, err := os.Open(dir + "/otlp.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	defer in.Close()
	sc := bufio.NewScanner(in)
	sc.Buffer(make([]byte, 1<<20), 1<<28)
	var um pmetric.JSONUnmarshaler
	flagged, unchecked, points := 0, 0, 0
	series := map[uint64]bool{}
	for sc.Scan() {
		md, err := um.UnmarshalMetrics(sc.Bytes())
		if err != nil {
			t.Fatal(err)
		}
		if err := p.ConsumeMetrics(context.Background(), md); err != nil {
			t.Fatal(err)
		}
		mp.cold.waitIdle()
	}
	_ = p.Shutdown(context.Background())
	checkDrainGauges(t, sink.AllMetrics())
	for _, md := range sink.AllMetrics() {
		eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
			v, ok := dp.Attributes().Get(attrFlags)
			if !ok {
				return
			}
			points++
			fl := uint16(v.Int())
			if fl&want != 0 {
				flagged++
				if id, ok := u64Attr(dp.Attributes(), attrSeriesID); ok {
					series[id] = true
				}
			}
			if fl&core.FlagUnchecked != 0 {
				unchecked++
			}
		})
	}
	st := &mp.cold.stats
	t.Logf("%d points: %d with %s on %d series, %d UNCHECKED; cold calls %d, errors %d, tables installed %d, rejected %d, dropped batches %d; table version %d",
		points, flagged, flagName, len(series), unchecked, st.calls.Load(), st.errors.Load(), st.tables.Load(), st.rejected.Load(),
		st.dropped.Load(), mp.eng.table.Version())
	if flagged == 0 && want != 0 {
		t.Errorf("no %s reached the hot path", flagName)
	}
	// With the cold path up, UNCHECKED is limited to the start (before the
	// first table) and moments of lapsed validity, as in-process.
	if unchecked > points/100 {
		t.Errorf("%d of %d points UNCHECKED with the cold path up", unchecked, points)
	}
	if st.errors.Load() != 0 || st.rejected.Load() != 0 || mp.eng.f.Stats().RejectedTables != 0 {
		t.Errorf("cold errors %d, rejected %d (core %d)", st.errors.Load(), st.rejected.Load(), mp.eng.f.Stats().RejectedTables)
	}
}

// checkDrainGauges checks the drain gauges in the output against
// PLAUSIBILITY_COLD_DRAIN and PLAUSIBILITY_COLD_OVERDUE (scenario seconds
// from t0, the simulator's epoch).
func checkDrainGauges(t *testing.T, mds []pmetric.Metrics) {
	type key struct{ name, comp, zone string }
	type pt struct {
		s float64 // scenario seconds
		v float64
	}
	got := map[key][]pt{}
	n := 0
	for _, md := range mds {
		rms := md.ResourceMetrics()
		for i := 0; i < rms.Len(); i++ {
			sms := rms.At(i).ScopeMetrics()
			for j := 0; j < sms.Len(); j++ {
				ms := sms.At(j).Metrics()
				for k := 0; k < ms.Len(); k++ {
					m := ms.At(k)
					if m.Name() != drainActive && m.Name() != drainOverdue {
						continue
					}
					dps := m.Gauge().DataPoints()
					for d := 0; d < dps.Len(); d++ {
						dp := dps.At(d)
						c, _ := dp.Attributes().Get("component")
						z, _ := dp.Attributes().Get("zone")
						kk := key{m.Name(), c.Str(), z.Str()}
						got[kk] = append(got[kk], pt{float64(int64(dp.Timestamp())-t0.UnixNano()) / 1e9, dp.DoubleValue()})
						n++
					}
				}
			}
		}
	}
	t.Logf("%d drain gauge points on %d series", n, len(got))
	check := func(name, spec string, needEnd bool) {
		for _, c := range strings.Fields(spec) {
			f := strings.Split(c, "/")
			if len(f) < 3 || (needEnd && len(f) < 4) {
				t.Fatalf("bad drain spec %q", c)
			}
			from, _ := strconv.ParseFloat(f[2], 64)
			to := math.Inf(1)
			if needEnd {
				to, _ = strconv.ParseFloat(f[3], 64)
				to += 2
			}
			ones, first, last := 0, math.Inf(1), math.Inf(-1)
			for _, p := range got[key{name, f[0], f[1]}] {
				if p.v != 1 {
					continue
				}
				ones++
				first, last = min(first, p.s), max(last, p.s)
				if p.s < from || p.s > to {
					t.Errorf("%s{%s,%s} = 1 at %.0f s, outside [%s, %.0f]", name, f[0], f[1], p.s, f[2], to)
				}
			}
			t.Logf("%s{component=%q,zone=%q} = 1 on %d points, %.0f s to %.0f s", name, f[0], f[1], ones, first, last)
			if ones == 0 {
				t.Errorf("no %s{component=%q,zone=%q} = 1", name, f[0], f[1])
			}
		}
	}
	check(drainActive, os.Getenv("PLAUSIBILITY_COLD_DRAIN"), true)
	check(drainOverdue, os.Getenv("PLAUSIBILITY_COLD_OVERDUE"), false)
}

// TestColdGRPCLogsEndToEnd replays a scenario's log lines through the
// processor's logs pipeline with the cold path in the loop over gRPC
// (pipeline "logs"; set PLAUSIBILITY_COLD_LOGS=1 and the variables of
// TestColdGRPCEndToEnd). The simulator writes log lines only as truth.jsonl
// "log" records (count lines of a template per component, zone and second),
// so the test turns them into OTLP log records: the first <*> of a template
// becomes a number, the second a callee name (payment, fraud, ledger in
// turn), so that one template appears as near-duplicate variants. It checks
// that the logs pipeline installs tables carrying template clusters, fewer
// clusters than clustered series, with no failed calls or rejected tables.
func TestColdGRPCLogsEndToEnd(t *testing.T) {
	dir, endpoint := os.Getenv("PLAUSIBILITY_COLD_DIR"), os.Getenv("PLAUSIBILITY_COLD_ENDPOINT")
	if dir == "" || endpoint == "" || os.Getenv("PLAUSIBILITY_COLD_LOGS") == "" {
		t.Skip("PLAUSIBILITY_COLD_LOGS, _DIR and _ENDPOINT not set (scripts/cold-grpc-e2e.sh)")
	}
	sink := new(consumertest.LogsSink)
	cfg := createDefaultConfig()
	cfg.MaxSeries = 1 << 20
	cfg.RetentionFactor = 0
	cfg.UseArrivalAttribute = true
	cfg.TickInterval = 1 << 62
	cfg.Cold.Endpoint = endpoint
	p, err := newFactory(&fakeClock{t: t0}).CreateLogs(context.Background(), processortest.NewNopSettings(componentType), cfg, sink)
	if err != nil {
		t.Fatal(err)
	}
	lp := lastLogs
	if err := p.Start(context.Background(), nil); err != nil {
		t.Fatal(err)
	}
	in, err := os.Open(dir + "/truth.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	defer in.Close()
	type logLine struct {
		Kind      string `json:"kind"`
		AtNs      int64  `json:"at_ns"`
		Zone      string `json:"zone"`
		Component string `json:"component"`
		Severity  string `json:"severity"`
		Body      string `json:"body"`
		Count     int64  `json:"count"`
	}
	var lines []logLine
	sc := bufio.NewScanner(in)
	sc.Buffer(make([]byte, 1<<20), 1<<24)
	for sc.Scan() {
		var l logLine
		if err := json.Unmarshal(sc.Bytes(), &l); err != nil {
			t.Fatal(err)
		}
		if l.Kind == "log" && l.Count > 0 {
			lines = append(lines, l)
		}
	}
	sort.SliceStable(lines, func(i, j int) bool { return lines[i].AtNs < lines[j].AtNs })
	callees := []string{"payment", "fraud", "ledger"}
	sev := map[string]plog.SeverityNumber{"WARN": plog.SeverityNumberWarn, "ERROR": plog.SeverityNumberError}
	records := 0
	for i := 0; i < len(lines); {
		// One request per simulated second.
		ld := plog.NewLogs()
		res := map[[2]string]plog.LogRecordSlice{}
		at := lines[i].AtNs
		for ; i < len(lines) && lines[i].AtNs == at; i++ {
			l := lines[i]
			k := [2]string{l.Component, l.Zone}
			lrs, ok := res[k]
			if !ok {
				rl := ld.ResourceLogs().AppendEmpty()
				rl.Resource().Attributes().PutStr("service.name", l.Component)
				rl.Resource().Attributes().PutStr("zone", l.Zone)
				lrs = rl.ScopeLogs().AppendEmpty().LogRecords()
				res[k] = lrs
			}
			gap := int64(time.Second) / l.Count
			for n := int64(0); n < l.Count; n++ {
				body := strings.Replace(l.Body, "<*>", strconv.FormatInt(100+n%900, 10), 1)
				body = strings.Replace(body, "<*>", callees[n%3], 1)
				ns := t0.UnixNano() + l.AtNs + gap*n + gap/2
				lr := lrs.AppendEmpty()
				lr.Body().SetStr(body)
				lr.SetSeverityText(l.Severity)
				lr.SetSeverityNumber(sev[l.Severity])
				lr.SetTimestamp(pcommon.Timestamp(ns))
				lr.Attributes().PutInt(attrArrival, ns)
				records++
			}
		}
		if err := p.ConsumeLogs(context.Background(), ld); err != nil {
			t.Fatal(err)
		}
		lp.cold.waitIdle()
	}
	_ = p.Shutdown(context.Background())
	st := &lp.cold.stats
	lp.eng.mu.Lock()
	series, ver := lp.eng.f.Stats().SeriesCount, lp.eng.table.Version()
	lp.eng.mu.Unlock()
	t.Logf("%d log records, %d series; cold calls %d, errors %d, tables installed %d, rejected %d; table version %d; last table: %d series in %d template clusters",
		records, series, st.calls.Load(), st.errors.Load(), st.tables.Load(), st.rejected.Load(), ver, st.clusters.Load(), st.clusterIDs.Load())
	if records == 0 {
		t.Fatal("no log lines in truth.jsonl")
	}
	if st.errors.Load() != 0 || st.rejected.Load() != 0 || st.tables.Load() == 0 {
		t.Errorf("cold errors %d, rejected %d, tables %d", st.errors.Load(), st.rejected.Load(), st.tables.Load())
	}
	if c, ids := st.clusters.Load(), st.clusterIDs.Load(); c == 0 || ids == 0 || ids >= c {
		t.Errorf("last table: %d clustered series in %d clusters; want fewer clusters than series", c, ids)
	}
}
