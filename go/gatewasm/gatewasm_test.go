package gatewasm

import (
	"context"
	"math"
	"testing"
)

// The WASM kernel accumulates evidence exactly as the native kernel does in
// crates/plausibility-control/src/gate.rs (kernel_evidence_accumulates_and_caps).
func TestKernelEvidence(t *testing.T) {
	ctx := context.Background()
	k, err := New(ctx, 1)
	if err != nil {
		t.Fatal(err)
	}
	defer k.Close(ctx)
	logE, err := k.Decide(ctx, []bool{true})
	if err != nil {
		t.Fatal(err)
	}
	if logE != 65536 || EValue(logE) != 2 {
		t.Fatalf("one clean witness: log2 e = %d, want 65536", logE)
	}
	logE, err = k.Decide(ctx, []bool{false, false, false})
	if err != nil {
		t.Fatal(err)
	}
	if math.Abs(EValue(logE)-0.25) > 1e-9 {
		t.Fatalf("after three flagged: e = %v, want 0.25", EValue(logE))
	}
	// A full buffer of observations in one tick.
	all := make([]bool, maxObservations)
	for i := range all {
		all[i] = true
	}
	if _, err := k.Decide(ctx, all); err != nil {
		t.Fatal(err)
	}
}

func TestDecideDoesNotAllocate(t *testing.T) {
	ctx := context.Background()
	k, err := New(ctx, 1)
	if err != nil {
		t.Fatal(err)
	}
	defer k.Close(ctx)
	obs := []bool{true}
	allocs := testing.AllocsPerRun(1000, func() {
		if _, err := k.Decide(ctx, obs); err != nil {
			t.Fatal(err)
		}
	})
	if allocs != 0 {
		t.Fatalf("%v allocations per decision", allocs)
	}
}

func benchDecide(b *testing.B, n int) {
	ctx := context.Background()
	k, err := New(ctx, 1)
	if err != nil {
		b.Fatal(err)
	}
	defer k.Close(ctx)
	obs := make([]bool, n)
	for i := range obs {
		obs[i] = i%2 == 0
	}
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if _, err := k.Decide(ctx, obs); err != nil {
			b.Fatal(err)
		}
	}
}

// One call of the control filter: one witness observation and a tick.
func BenchmarkDecide1(b *testing.B) { benchDecide(b, 1) }

// One observation per hazard check (ten) and a tick.
func BenchmarkDecide10(b *testing.B) { benchDecide(b, 10) }

// The kernel's whole delta buffer in one tick.
func BenchmarkDecide64(b *testing.B) { benchDecide(b, 64) }

// Compile and instantiate a tile (paid once per tile, not per decision).
func BenchmarkInstantiate(b *testing.B) {
	ctx := context.Background()
	b.ReportAllocs()
	for i := 0; i < b.N; i++ {
		k, err := New(ctx, 1)
		if err != nil {
			b.Fatal(err)
		}
		k.Close(ctx)
	}
}
