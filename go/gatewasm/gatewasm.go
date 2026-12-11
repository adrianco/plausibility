// Package gatewasm runs ruVector's cognitum-gate-kernel (compiled to
// WebAssembly by build.sh) in-process under wazero, to measure whether the
// coherence gate's kernel can sit inside a Go process such as the
// OpenTelemetry Collector, and at what cost per decision (ADR 13,
// acceptance criterion 24).
//
// One decision is what the control filter asks of the kernel per call
// (crates/plausibility-control/src/gate.rs, KernelEvidence): ingest witness
// observations into the controller's tile and tick it, then read the tile's
// log e-value from the 64-byte report.
package gatewasm

import (
	"context"
	_ "embed"
	"encoding/binary"
	"fmt"
	"math"

	"github.com/tetratelabs/wazero"
	"github.com/tetratelabs/wazero/api"
)

//go:embed testdata/cognitum_gate_kernel.wasm
var kernelWasm []byte

// Layouts at ruVector 36563ff (crates/cognitum-gate-kernel/src/delta.rs,
// report.rs): a Delta is 16 bytes (tag, sequence, source tile, reserved,
// u32 timestamp, 8-byte payload); an Observation payload is vertex u16,
// type u8, flags u8, value u32. A TileReport is 64 bytes with log_e_value
// (i32, log2 e x 65536) at offset 16.
const (
	deltaSize        = 16
	tagObservation   = 4
	obsTypeWitness   = 3
	reportSize       = 64
	reportLogEOffset = 16
	maxObservations  = 64 // the kernel's delta buffer
)

// Kernel is one gate tile in its own WebAssembly instance.
type Kernel struct {
	rt     wazero.Runtime
	mod    api.Module
	mem    api.Memory
	ingest api.Function
	tick   api.Function
	base   uint32 // scratch page for deltas and the report
	ticks  uint64
	stack  []uint64
	deltas [maxObservations * deltaSize]byte
}

// New compiles and instantiates the kernel and initialises tile `id`.
func New(ctx context.Context, id uint8) (*Kernel, error) {
	rt := wazero.NewRuntimeWithConfig(ctx, wazero.NewRuntimeConfigCompiler())
	mod, err := rt.InstantiateWithConfig(ctx, kernelWasm, wazero.NewModuleConfig().WithName(""))
	if err != nil {
		rt.Close(ctx)
		return nil, fmt.Errorf("instantiate: %w", err)
	}
	k := &Kernel{rt: rt, mod: mod, mem: mod.Memory(), stack: make([]uint64, 2)}
	for _, name := range []string{"init_tile", "ingest_delta", "tick"} {
		if mod.ExportedFunction(name) == nil {
			rt.Close(ctx)
			return nil, fmt.Errorf("export %s missing", name)
		}
	}
	k.ingest = mod.ExportedFunction("ingest_delta")
	k.tick = mod.ExportedFunction("tick")
	// A fresh page above everything the module uses.
	prev, ok := k.mem.Grow(1)
	if !ok {
		rt.Close(ctx)
		return nil, fmt.Errorf("memory grow failed")
	}
	k.base = prev * 65536
	if _, err := mod.ExportedFunction("init_tile").Call(ctx, uint64(id)); err != nil {
		rt.Close(ctx)
		return nil, err
	}
	for i := 0; i < maxObservations; i++ {
		k.deltas[i*deltaSize] = tagObservation
		k.deltas[i*deltaSize+8+2] = obsTypeWitness
	}
	return k, nil
}

// Close releases the runtime.
func (k *Kernel) Close(ctx context.Context) error { return k.rt.Close(ctx) }

// Decide ingests one witness observation per element of `clean` (true:
// likelihood ratio 2, false: 0.5), ticks the tile, and returns its log2
// e-value in the kernel's fixed point (x 65536). It does not allocate.
func (k *Kernel) Decide(ctx context.Context, clean []bool) (int32, error) {
	n := len(clean)
	if n > maxObservations {
		return 0, fmt.Errorf("at most %d observations per tick", maxObservations)
	}
	for i, c := range clean {
		f := byte(0)
		if c {
			f = 1
		}
		k.deltas[i*deltaSize+8+3] = f
	}
	if !k.mem.Write(k.base, k.deltas[:n*deltaSize]) {
		return 0, fmt.Errorf("memory write")
	}
	for i := 0; i < n; i++ {
		k.stack[0] = uint64(k.base) + uint64(i*deltaSize)
		k.stack[1] = deltaSize
		if err := k.ingest.CallWithStack(ctx, k.stack); err != nil {
			return 0, err
		}
		if k.stack[0] != 1 {
			return 0, fmt.Errorf("ingest_delta refused delta %d", i)
		}
	}
	k.ticks++
	report := k.base + maxObservations*deltaSize
	k.stack[0] = k.ticks
	k.stack[1] = uint64(report)
	if err := k.tick.CallWithStack(ctx, k.stack); err != nil {
		return 0, err
	}
	b, ok := k.mem.Read(report+reportLogEOffset, 4)
	if !ok {
		return 0, fmt.Errorf("memory read")
	}
	return int32(binary.LittleEndian.Uint32(b)), nil
}

// EValue converts the kernel's fixed-point log2 e-value.
func EValue(logE int32) float64 { return math.Exp2(float64(logE) / 65536) }
