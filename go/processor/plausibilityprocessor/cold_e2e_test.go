package plausibilityprocessor

import (
	"bufio"
	"context"
	"os"
	"strings"
	"testing"

	"go.opentelemetry.io/collector/consumer/consumertest"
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
// ZEROED) reaches the hot path's verdicts, with no failed calls and no
// rejected tables.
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
	if want == 0 {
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
	if flagged == 0 {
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
