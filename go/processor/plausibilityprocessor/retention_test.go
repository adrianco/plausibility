package plausibilityprocessor

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"testing"
	"time"

	"go.opentelemetry.io/collector/consumer/consumertest"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.opentelemetry.io/collector/processor/processortest"

	"github.com/adrianco/plausibility/go/core"
)

// missingFlagged counts the records carrying MISSING in the processor's
// output: plausibility.missing points (Missing records) and points whose
// flags attribute has the MISSING bit (the sample after a gap). Staleness
// markers are not records.
func missingFlagged(mds []pmetric.Metrics) (records, samples int) {
	for _, md := range mds {
		eachPoint(md, func(name string, dp pmetric.NumberDataPoint) {
			if dp.Flags().NoRecordedValue() {
				return
			}
			if name == "plausibility.missing" {
				records++
				return
			}
			if v, ok := dp.Attributes().Get(attrFlags); ok && v.Int()&int64(core.FlagMissing) != 0 {
				samples++
			}
		})
	}
	return
}

// TestRetentionKeepsMissing mirrors the single-missing scenario that showed
// 8 MISSING against 10 in Prometheus (STATUS.md next step 3): five series
// at a 1 s interval (stale deadline 3 s, retention 10 x 3 s = 30 s) stop
// for 60, 45, 20, 25 and 10 s. Each gap is one Missing record plus one
// returning sample flagged MISSING, 10 in all, as the reference (which never
// retires) reports. Before the fix, the two series silent for longer than
// their retention were retired and came back as new series without the flag:
// 5 Missing records and 3 flagged samples, 8.
func TestRetentionKeepsMissing(t *testing.T) {
	gaps := []struct{ start, dur int }{{20, 60}, {100, 45}, {170, 20}, {200, 25}, {240, 10}}
	run := func(retention uint32) (int, int, *metricsProcessor) {
		cfg := createDefaultConfig()
		cfg.RetentionFactor = retention
		sec := time.Second
		cfg.Default.ExpectedInterval = &sec
		p, sink, clk := newMetrics(t, cfg)
		cfg.TickInterval = time.Second // sweep period
		mp := lastMetrics
		buried := 0
		for s := 0; s < 300; s++ {
			var pts []point
			for i, g := range gaps {
				if s >= g.start && s < g.start+g.dur {
					continue
				}
				pts = append(pts, point{name: fmt.Sprintf("s%d", i), ev: clk.Now(), v: float64(s % 7)})
			}
			if err := p.ConsumeMetrics(context.Background(), build(nil, pts...)); err != nil {
				t.Fatal(err)
			}
			buried = max(buried, len(mp.eng.gone))
			clk.Advance(time.Second)
		}
		if retention != 0 && buried == 0 {
			t.Errorf("retention %d: no series was retired while MISSING; the test does not exercise retention", retention)
		}
		r, s := missingFlagged(sink.AllMetrics())
		return r, s, mp
	}
	r0, s0, _ := run(0)
	if r0 != 5 || s0 != 5 {
		t.Fatalf("without retention: %d Missing records and %d flagged samples, want 5 and 5", r0, s0)
	}
	r10, s10, mp := run(10)
	t.Logf("retention 10: %d Missing records + %d flagged samples = %d (reference 10)", r10, s10, r10+s10)
	if r10+s10 != 10 {
		t.Fatalf("retention 10: %d MISSING (%d records, %d samples), want 10", r10+s10, r10, s10)
	}
	if len(mp.eng.gone) != 0 || len(mp.eng.goneQ) != 0 {
		t.Errorf("returned series still buried: %v", mp.eng.goneQ)
	}
}

// TestRetentionWaitsForMissing: a series is not retired by timeout before
// its Missing record has been reported, even when the retention is shorter
// than its staleness deadline (here after a table change made the deadline
// longer than the retention computed when the series was created).
func TestRetentionWaitsForMissing(t *testing.T) {
	if !expired(31, 30, true) || expired(31, 30, false) || expired(30, 30, true) {
		t.Fatal("expired: retire after retention only once Missing was reported")
	}
	if !expired(61, 30, false) {
		t.Fatal("expired: backstop at twice the retention")
	}
	cfg := createDefaultConfig()
	cfg.RetentionFactor = 1
	p, sink, clk := newMetrics(t, cfg)
	cfg.TickInterval = time.Second
	mp := lastMetrics
	_ = p.ConsumeMetrics(context.Background(), build(nil, point{name: "a", ev: clk.Now(), v: 1}))
	// Shorten the remembered retention below the deadline (30 s by default).
	for _, m := range mp.meta {
		m.retainNs = int64(10 * time.Second)
	}
	clk.Advance(20 * time.Second)
	tickMetrics(t, p)
	if len(mp.meta) != 1 {
		t.Fatal("retired before its Missing record")
	}
	clk.Advance(11 * time.Second) // past the 30 s deadline: Missing, then retire
	tickMetrics(t, p)
	if r, _ := missingFlagged(sink.AllMetrics()); r != 1 || len(mp.meta) != 0 {
		t.Fatalf("Missing records %d, series left %d; want 1 and 0", r, len(mp.meta))
	}
	// An explicit staleness marker forgets the buried series: its return is new.
	md := build(nil, point{name: "a", ev: clk.Now(), v: 0})
	md.ResourceMetrics().At(0).ScopeMetrics().At(0).Metrics().At(0).Gauge().DataPoints().At(0).
		SetFlags(pmetric.DefaultDataPointFlags.WithNoRecordedValue(true))
	_ = p.ConsumeMetrics(context.Background(), md)
	if len(mp.eng.gone) != 0 {
		t.Fatal("staleness marker did not forget the buried series")
	}
}

// TestReplayRetentionMissing replays a simulator scenario (default
// single-missing; PLAUSIBILITY_REPLAY_DIR as for TestReplaySimulatorOTLP,
// with the reference output in expected.jsonl or lean.jsonl) with the
// collector's default retention (10) and checks the number of records
// carrying MISSING equals the reference's. This is the measurement behind
// "8 against 10" (deploy/check.sh runs with retention off for that reason).
func TestReplayRetentionMissing(t *testing.T) {
	dir := os.Getenv("PLAUSIBILITY_REPLAY_DIR")
	if dir == "" {
		t.Skip("PLAUSIBILITY_REPLAY_DIR not set")
	}
	expected := dir + "/expected.jsonl"
	if _, err := os.Stat(expected); err != nil {
		expected = dir + "/lean.jsonl"
	}
	f, err := os.Open(expected)
	if err != nil {
		t.Fatal(err)
	}
	want := 0
	sc := bufio.NewScanner(f)
	sc.Buffer(make([]byte, 1<<20), 1<<26)
	for sc.Scan() {
		var r struct {
			Verdict struct {
				Flags int `json:"flags"`
			} `json:"verdict"`
		}
		if err := json.Unmarshal(sc.Bytes(), &r); err != nil {
			t.Fatal(err)
		}
		if r.Verdict.Flags&int(core.FlagMissing) != 0 {
			want++
		}
	}
	f.Close()
	for _, retention := range []uint32{0, 10} {
		sink := new(consumertest.MetricsSink)
		cfg := createDefaultConfig()
		cfg.MaxSeries = 1 << 20
		cfg.RetentionFactor = retention
		cfg.UseArrivalAttribute = true
		cfg.ThresholdTableFile = dir + "/input.jsonl"
		p, err := newFactory(&fakeClock{t: t0}).CreateMetrics(context.Background(), processortest.NewNopSettings(componentType), cfg, sink)
		if err != nil {
			t.Fatal(err)
		}
		_ = p.Start(context.Background(), nil)
		in, err := os.Open(dir + "/otlp.jsonl")
		if err != nil {
			t.Fatal(err)
		}
		sc := bufio.NewScanner(in)
		sc.Buffer(make([]byte, 1<<20), 1<<28)
		var um pmetric.JSONUnmarshaler
		for sc.Scan() {
			md, err := um.UnmarshalMetrics(sc.Bytes())
			if err != nil {
				t.Fatal(err)
			}
			if err := p.ConsumeMetrics(context.Background(), md); err != nil {
				t.Fatal(err)
			}
		}
		in.Close()
		_ = p.Shutdown(context.Background())
		r, s := missingFlagged(sink.AllMetrics())
		t.Logf("retention %d: %d MISSING (%d records, %d samples); reference %d", retention, r+s, r, s, want)
		if r+s != want {
			t.Errorf("retention %d: %d MISSING, reference %d", retention, r+s, want)
		}
	}
}
