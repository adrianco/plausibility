package plausibilityprocessor

import (
	"bytes"
	"context"
	"math"
	"net"
	"strings"
	"sync"
	"testing"
	"time"

	"go.opentelemetry.io/collector/pdata/pmetric"
	"google.golang.org/grpc"

	"github.com/adrianco/plausibility/go/core"
	"github.com/adrianco/plausibility/go/internal/corpus"
	"github.com/adrianco/plausibility/go/processor/coldpb"
)

// fakeCold is an in-process cold path: it records requests and, once it has
// the host table, publishes it back with ZEROED on series flagID.
type fakeCold struct {
	coldpb.UnimplementedColdPathServer
	mu     sync.Mutex
	reqs   []*coldpb.BatchRequest
	base   *core.TableSpec
	flagID uint64
}

func (f *fakeCold) Batch(_ context.Context, req *coldpb.BatchRequest) (*coldpb.BatchResponse, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.reqs = append(f.reqs, req)
	for _, b := range req.Batches {
		if len(b.BaseTable) > 0 {
			spec, err := corpus.ParseConfig(b.BaseTable)
			if err != nil {
				return nil, err
			}
			f.base = &spec
		}
	}
	if f.base == nil {
		return &coldpb.BatchResponse{NeedBase: true}, nil
	}
	f.base.Version++
	t := *f.base
	t.ColdEnabled = true
	e := t.Default
	e.ColdFlags = core.FlagZeroed
	e.ColdValidUntilNs = math.MaxInt64
	t.Series = map[uint64]core.SeriesEntry{f.flagID: e}
	return &coldpb.BatchResponse{Table: corpus.AppendConfig(nil, &t), Version: uint32(t.Version)}, nil
}

func startFakeCold(t *testing.T, f coldpb.ColdPathServer) string {
	t.Helper()
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	s := grpc.NewServer()
	coldpb.RegisterColdPathServer(s, f)
	go func() { _ = s.Serve(l) }()
	t.Cleanup(s.Stop)
	return l.Addr().String()
}

func flagsOf(t *testing.T, md pmetric.Metrics, name string) int64 {
	t.Helper()
	var fl int64 = -1
	eachPoint(md, func(n string, dp pmetric.NumberDataPoint) {
		if n == name {
			fl = intAttr(t, dp, attrFlags)
		}
	})
	return fl
}

// TestColdClientInstallsTables: micro-batches reach the cold path at batch
// boundaries with the host table, classes and records, and the table it
// publishes is installed, so its cold flag reaches the hot path's verdicts.
func TestColdClientInstallsTables(t *testing.T) {
	f := &fakeCold{flagID: SeriesID("a")}
	cfg := createDefaultConfig()
	cfg.Cold.Endpoint = startFakeCold(t, f)
	p, _, clk := newMetrics(t, cfg)
	mp := lastMetrics
	if mp.cold == nil {
		t.Fatal("no cold client")
	}
	feed := func() pmetric.Metrics {
		md := build(nil, point{name: "a", ev: clk.Now(), v: 1}, point{name: "b", ev: clk.Now(), v: 1})
		if err := p.ConsumeMetrics(context.Background(), md); err != nil {
			t.Fatal(err)
		}
		return md
	}
	for i := 0; i < 3; i++ {
		if fl := flagsOf(t, feed(), "a"); fl&int64(core.FlagZeroed) != 0 {
			t.Fatalf("ZEROED before any cold table (flags %d)", fl)
		}
		clk.Advance(time.Second)
	}
	mp.cold.waitIdle()
	md := feed()
	mp.cold.waitIdle()
	if fl := flagsOf(t, md, "a"); fl&int64(core.FlagZeroed) == 0 {
		t.Fatalf("a: cold ZEROED did not reach the hot path (flags %d)", fl)
	}
	// The table declares cold_enabled and gives b no cold entry: b gets
	// UNCHECKED (hot-path.md section 8), not ZEROED.
	if fl := flagsOf(t, md, "b"); fl&int64(core.FlagZeroed) != 0 || fl&int64(core.FlagUnchecked) == 0 {
		t.Fatalf("b flags %d, want UNCHECKED and not ZEROED", fl)
	}
	if st := mp.eng.f.Stats(); st.RejectedTables != 0 {
		t.Errorf("rejected tables %d", st.RejectedTables)
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	var base, records, classes, batches int
	var lastBoundary int64
	for _, r := range f.reqs {
		for _, b := range r.Batches {
			batches++
			if len(b.BaseTable) > 0 {
				base++
				if !bytes.Contains(b.BaseTable, []byte(`"threshold_version":1,`)) {
					t.Errorf("base table not at the installed version: %s", b.BaseTable[:60])
				}
			}
			records += strings.Count(string(b.Records), "\n")
			classes += len(b.Classes)
			if b.BoundaryNs <= lastBoundary || b.BoundaryNs%int64(time.Second) != 0 {
				t.Errorf("boundary %d after %d", b.BoundaryNs, lastBoundary)
			}
			lastBoundary = b.BoundaryNs
		}
	}
	if base != 1 || batches != 3 || records != 6 || classes != 2 {
		t.Errorf("sent %d base tables, %d batches, %d records, %d classes; want 1, 3, 6, 2", base, batches, records, classes)
	}
	if n := mp.cold.stats.tables.Load(); n < 1 {
		t.Errorf("tables installed %d", n)
	}
}

// TestColdClientFailsOpen: with the cold path unreachable the hot path keeps
// judging on its table, calls are counted as errors, and the ring keeps only
// the newest batches.
func TestColdClientFailsOpen(t *testing.T) {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	addr := l.Addr().String()
	l.Close() // nothing listens here
	cfg := createDefaultConfig()
	cfg.Cold.Endpoint = addr
	cfg.Cold.RingBatches = 2
	cfg.Cold.Timeout = 200 * time.Millisecond
	p, _, clk := newMetrics(t, cfg)
	mp := lastMetrics
	for i := 0; i < 6; i++ {
		md := build(nil, point{name: "a", ev: clk.Now(), v: 1})
		if err := p.ConsumeMetrics(context.Background(), md); err != nil {
			t.Fatal(err)
		}
		if fl := flagsOf(t, md, "a"); fl != 0 {
			t.Fatalf("flags %d with the cold path down and no cold table", fl)
		}
		mp.cold.waitIdle()
		clk.Advance(time.Second)
	}
	st := &mp.cold.stats
	if st.errors.Load() == 0 || st.tables.Load() != 0 {
		t.Fatalf("errors %d, tables %d", st.errors.Load(), st.tables.Load())
	}
	mp.cold.mu.Lock()
	ring := len(mp.cold.ring)
	mp.cold.mu.Unlock()
	if ring > 2 || st.dropped.Load() == 0 {
		t.Fatalf("ring %d batches, dropped %d; want at most 2 kept and some dropped", ring, st.dropped.Load())
	}
	if err := p.Shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
}

// TestColdClientOffByDefault: no cold client unless cold.endpoint is set.
func TestColdClientOffByDefault(t *testing.T) {
	_, _, _ = newMetrics(t, nil)
	if lastMetrics.cold != nil {
		t.Fatal("cold client created without cold.endpoint")
	}
}
