package plausibilityprocessor

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"strconv"
	"testing"

	"go.opentelemetry.io/collector/consumer/consumertest"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/processor/processortest"
)

// TestReplaySimulatorOTLP replays a simulator OTLP/JSON file through the
// processor (with the scenario's threshold table and arrival attributes)
// and checks every annotated point's verdict against the Lean model's
// output for the same input. Set PLAUSIBILITY_REPLAY_DIR to a directory
// holding otlp.jsonl, input.jsonl and lean.jsonl
// (plausibility-sim run --otlp-file DIR/otlp.jsonl --out DIR, then
// plausibility-lean DIR/input.jsonl > DIR/lean.jsonl). PLAUSIBILITY_REPLAY_EXPECTED
// names another expected file (for example plausibility-run-go output).
// The simulator's OTLP export does not yet carry configuration classes, so
// the test stamps plausibility.class on each point from input.jsonl.
func TestReplaySimulatorOTLP(t *testing.T) {
	dir := os.Getenv("PLAUSIBILITY_REPLAY_DIR")
	if dir == "" {
		t.Skip("PLAUSIBILITY_REPLAY_DIR not set")
	}
	const epoch = 1_796_860_800_000_000_000 // simulator DEFAULT_EPOCH_UNIX_NS
	type key struct {
		series  uint64
		arrival int64
		event   int64
		seq     uint64
	}
	type verdict struct {
		Confidence int    `json:"confidence"`
		Action     string `json:"action"`
		Flags      int    `json:"flags"`
		Suppressed int    `json:"suppressed"`
		LagMs      int    `json:"lag_ms"`
		Rung       string `json:"rung"`
	}
	want := map[key]verdict{}
	actions := map[string]int{}
	expected := os.Getenv("PLAUSIBILITY_REPLAY_EXPECTED")
	if expected == "" {
		expected = dir + "/lean.jsonl"
	}
	classes := map[uint64]uint64{}
	type retire struct {
		at     int64
		series uint64
	}
	var retires []retire
	if fi, err := os.Open(dir + "/input.jsonl"); err == nil {
		s := bufio.NewScanner(fi)
		s.Buffer(make([]byte, 1<<20), 1<<26)
		now := int64(-1 << 62)
		for s.Scan() {
			var r struct {
				Kind      string `json:"kind"`
				Series    string `json:"series"`
				Class     uint64 `json:"class"`
				ArrivalNs int64  `json:"arrival_ns"`
				NowNs     int64  `json:"now_ns"`
			}
			if json.Unmarshal(s.Bytes(), &r) != nil {
				continue
			}
			id, _ := strconv.ParseUint(r.Series, 10, 64)
			switch r.Kind {
			case "sample":
				now = max(now, r.ArrivalNs)
				if r.Class != 0 {
					classes[id] = r.Class
				}
			case "tick":
				now = max(now, r.NowNs)
			case "retire":
				retires = append(retires, retire{now, id})
			}
		}
		fi.Close()
	}
	// The simulator's OTLP export has no retire signal; stand in a
	// staleness marker (NoRecordedValue), which the processor maps to retire.
	marker := func(r retire) pmetric.Metrics {
		md := pmetric.NewMetrics()
		m := md.ResourceMetrics().AppendEmpty().ScopeMetrics().AppendEmpty().Metrics().AppendEmpty()
		m.SetName("marker")
		dp := m.SetEmptyGauge().DataPoints().AppendEmpty()
		dp.Attributes().PutStr(attrSeriesID, strconv.FormatUint(r.series, 10))
		dp.Attributes().PutInt(attrArrival, epoch+r.at)
		dp.SetFlags(pmetric.DefaultDataPointFlags.WithNoRecordedValue(true))
		return md
	}
	f, err := os.Open(expected)
	if err != nil {
		t.Fatal(err)
	}
	sc := bufio.NewScanner(f)
	sc.Buffer(make([]byte, 1<<20), 1<<26)
	for sc.Scan() {
		var r struct {
			Kind      string  `json:"kind"`
			Series    string  `json:"series"`
			ArrivalNs int64   `json:"arrival_ns"`
			EventNs   int64   `json:"event_ns"`
			Seq       string  `json:"seq"`
			Verdict   verdict `json:"verdict"`
		}
		if err := json.Unmarshal(sc.Bytes(), &r); err != nil {
			t.Fatal(err)
		}
		actions[r.Kind+"/"+r.Verdict.Action]++
		if r.Kind == "sample" {
			s, _ := strconv.ParseUint(r.Series, 10, 64)
			q, _ := strconv.ParseUint(r.Seq, 10, 64)
			want[key{s, r.ArrivalNs, r.EventNs, q}] = r.Verdict
		}
	}
	f.Close()

	clk := &fakeClock{t: t0}
	sink := new(consumertest.MetricsSink)
	cfg := createDefaultConfig()
	cfg.MaxSeries = 1 << 20
	cfg.RetentionFactor = 0
	cfg.UseArrivalAttribute = true
	cfg.ThresholdTableFile = dir + "/input.jsonl"
	cfg.TickInterval = 1 << 62
	p, err := newFactory(clk).CreateMetrics(context.Background(), processortest.NewNopSettings(componentType), cfg, sink)
	if err != nil {
		t.Fatal(err)
	}
	_ = p.Start(context.Background(), nil)
	in, err := os.Open(dir + "/otlp.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	defer in.Close()
	sc = bufio.NewScanner(in)
	sc.Buffer(make([]byte, 1<<20), 1<<28)
	var um pmetric.JSONUnmarshaler
	checked, mismatches := 0, 0
	got := map[string]int{}
	for sc.Scan() {
		md, err := um.UnmarshalMetrics(sc.Bytes())
		if err != nil {
			t.Fatal(err)
		}
		first := int64(1<<63 - 1)
		eachPoint(md, func(_ string, dp pmetric.NumberDataPoint) {
			if id, ok := u64Attr(dp.Attributes(), attrSeriesID); ok && classes[id] != 0 {
				dp.Attributes().PutInt(attrClass, int64(classes[id]))
			}
			if a, ok := u64Attr(dp.Attributes(), attrArrival); ok {
				first = min(first, int64(a)-epoch)
			}
		})
		for len(retires) > 0 && retires[0].at <= first {
			if err := p.ConsumeMetrics(context.Background(), marker(retires[0])); err != nil {
				t.Fatal(err)
			}
			retires = retires[1:]
		}
		if err := p.ConsumeMetrics(context.Background(), md); err != nil {
			t.Fatal(err)
		}
		eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
			if dp.Flags().NoRecordedValue() {
				return
			}
			act := strAttr(dp, attrAction)
			_, isAgg := dp.Attributes().Get(attrCount)
			switch {
			case name == "plausibility.missing":
				got["missing/missing"]++
				return
			case isAgg && act == "summarise":
				got["summary/summarise"]++
				return
			case isAgg:
				got["run/"+act]++
				return
			}
			got["sample/"+act]++
			s, _ := u64Attr(dp.Attributes(), attrSeriesID)
			a, _ := u64Attr(dp.Attributes(), attrArrival)
			k := key{s, int64(a) - epoch, int64(dp.Timestamp()) - epoch, seqOf(dp.Attributes())}
			w, ok := want[k]
			checked++
			v := verdict{int(intAttr(t, dp, attrConfidence)), act, int(intAttr(t, dp, attrFlags)),
				int(intAttr(t, dp, attrSuppressed)), int(intAttr(t, dp, attrLagMs)), strAttr(dp, attrRung)}
			if !ok || v != w {
				mismatches++
				if mismatches <= 5 {
					t.Errorf("point %v: processor %+v, lean %+v (found %v)", k, v, w, ok)
				}
			}
		})
	}
	_ = p.Shutdown(context.Background())
	for _, md := range sink.AllMetrics()[len(sink.AllMetrics())-1:] {
		eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
			if _, isAgg := dp.Attributes().Get(attrCount); isAgg {
				if a := strAttr(dp, attrAction); a == "summarise" {
					got["summary/summarise"]++
				} else {
					got["run/"+a]++
				}
			}
		})
	}
	t.Logf("checked %d sample verdicts, %d mismatches", checked, mismatches)
	t.Logf("lean records by kind/action: %v", actions)
	t.Logf("processor records:           %v", got)
	if fmt.Sprint(actions) != fmt.Sprint(got) {
		t.Errorf("record counts differ")
	}
}
