// Command plausibility-run-go runs the Go hot path over an input.jsonl stream
// (docs/spec/formats.md) and writes output.jsonl to stdout.
//
// Usage: plausibility-run-go [input.jsonl] > output.jsonl   (stdin if omitted)
//
// Batch mode: a line {"kind":"end"} ends one stream; it is echoed, and the
// next line starts a new stream with its own config.
//
// Records are processed as they are read, in memory independent of the
// input's length, like the Lean model and the Rust plausibility-run.
//
// Series capacity. The filter is built with a fixed capacity, and behaves
// identically to an unbounded table under the cap rule as long as the
// capacity is at least min(distinct series, largest max_series) of the
// stream, where the distinct series include every id a table maps to a
// template cluster (revision 7: representatives need not be sample ids).
// With a file, a pre-scan that keeps only series ids gives exactly
// that. With stdin, up to 65 536 records of a stream are held back to find
// it (enough for any differential-test stream); a longer stream is built
// with the largest max_series seen so far, at least 1M (the default), and
// at most 4M series.
package main

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"os"
	"runtime/debug"
	"time"

	"github.com/adrianco/plausibility/go/core"
	"github.com/adrianco/plausibility/go/internal/corpus"
)

const (
	maxCapacity = 1 << 22
	holdBack    = 1 << 16 // stdin: records held to size a stream
)

type writer struct {
	w   *bufio.Writer
	buf []byte
}

func (w *writer) Emit(r *core.Record) {
	w.buf = corpus.AppendRecord(w.buf[:0], r)
	w.buf = append(w.buf, '\n')
	w.w.Write(w.buf)
}

func die(out *writer, format string, a ...any) {
	out.w.Flush()
	fmt.Fprintf(os.Stderr, format+"\n", a...)
	os.Exit(1)
}

func scanner(r io.Reader) *bufio.Scanner {
	sc := bufio.NewScanner(r)
	sc.Buffer(make([]byte, 1<<20), 1<<30)
	return sc
}

// sizer tracks min(distinct series, largest max_series) of one stream.
type sizer struct {
	maxSeries uint64
	distinct  map[uint64]struct{}
}

func (z *sizer) add(ev *corpus.Event) {
	switch ev.Kind {
	case corpus.EvConfig:
		z.maxSeries = max(z.maxSeries, ev.Spec.MaxSeries)
		// Revision 7: a sample is kept under its cluster representative, which
		// need not appear as a sample id itself; every representative is a
		// key of some table's clusters.
		for id := range ev.Spec.Clusters {
			if z.distinct == nil {
				z.distinct = map[uint64]struct{}{}
			}
			z.distinct[id] = struct{}{}
		}
	case corpus.EvSample:
		if z.distinct == nil {
			z.distinct = map[uint64]struct{}{}
		}
		z.distinct[ev.Sample.Series] = struct{}{}
	}
}

func (z *sizer) capacity() uint64 {
	return max(1, min(uint64(len(z.distinct)), z.maxSeries, maxCapacity))
}

func (z *sizer) reset() { z.maxSeries = 0; clear(z.distinct) }

// prescan returns the capacity of each stream of a batch file. It keeps only
// the series ids, so its memory is proportional to the distinct series.
func prescan(path string) ([]uint64, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	var caps []uint64
	var z sizer
	sc := scanner(f)
	for sc.Scan() {
		line := sc.Bytes()
		if !bytes.Contains(line, []byte(`"kind"`)) {
			continue
		}
		ev, err := corpus.ParseInputLine(line)
		if err != nil {
			continue // reported by the main pass
		}
		if ev.Kind == corpus.EvEnd {
			caps = append(caps, z.capacity())
			z.reset()
			continue
		}
		z.add(&ev)
	}
	caps = append(caps, z.capacity())
	return caps, sc.Err()
}

func main() {
	if os.Getenv("GOGC") == "" {
		// The filter's tables are allocated for its capacity up front (with
		// stdin, 1M series for a long stream: about 290 MB reserved, nearly all
		// untouched). The default GOGC of 100 would let parsing garbage grow
		// to that size again before collecting; 10 keeps it small.
		debug.SetGCPercent(10)
	}
	var in io.Reader = os.Stdin
	var caps []uint64 // per stream, from the pre-scan of a file
	out := &writer{w: bufio.NewWriterSize(os.Stdout, 1<<20)}
	defer out.w.Flush()
	if len(os.Args) > 1 && os.Args[1] != "-" {
		var err error
		if caps, err = prescan(os.Args[1]); err != nil {
			die(out, "%v", err)
		}
		fi, err := os.Open(os.Args[1])
		if err != nil {
			die(out, "%v", err)
		}
		defer fi.Close()
		in = fi
	}

	var f *core.Filter // nil until the stream's filter is built
	var held []corpus.Event
	var z sizer
	stream, lineNo, samples := 0, 0, 0
	t0 := time.Now()

	process := func(ev *corpus.Event) {
		switch ev.Kind {
		case corpus.EvConfig:
			_ = f.PublishSpec(ev.Spec)
		case corpus.EvSample:
			samples++
			f.Observe(&ev.Sample, out)
		case corpus.EvTick:
			f.Tick(ev.NowNs, out)
		case corpus.EvFlush:
			f.Flush(out)
		case corpus.EvRetire:
			f.Retire(ev.Sample.Series, out)
		}
	}
	// build creates the stream's filter from its first (config) event and
	// replays the held-back events through it.
	build := func(capacity uint64) {
		first := &held[0]
		if first.Kind != corpus.EvConfig {
			die(out, "stream %d does not start with a config line", stream+1)
		}
		t, err := core.NewTable(first.Spec)
		if err != nil {
			die(out, "invalid initial table: %v", err)
		}
		f = core.NewFilterWithCapacity(t, int(capacity))
		for i := 1; i < len(held); i++ {
			process(&held[i])
		}
		clear(held)
		held = held[:0]
	}
	endStream := func() {
		if f == nil && len(held) > 0 {
			build(z.capacity())
		}
		f = nil
		z.reset()
		stream++
	}

	sc := scanner(in)
	for sc.Scan() {
		lineNo++
		line := sc.Bytes()
		if len(line) == 0 {
			continue
		}
		ev, err := corpus.ParseInputLine(line)
		if err != nil {
			if ev.Kind == corpus.EvConfig && (f != nil || len(held) > 0) {
				// An undecodable later table is rejected like an invalid one.
				ev.Spec.MaxSeries = 0
			} else {
				die(out, "line %d: %v", lineNo, err)
			}
		}
		if ev.Kind == corpus.EvEnd {
			endStream()
			out.w.WriteString("{\"kind\":\"end\"}\n")
			continue
		}
		if f != nil {
			process(&ev)
			continue
		}
		held = append(held, ev)
		if stream < len(caps) { // file: capacity known
			build(caps[stream])
			continue
		}
		z.add(&ev) // stdin: hold back to size the stream
		if len(held) >= holdBack {
			build(min(max(z.maxSeries, core.DefaultMaxSeries), maxCapacity))
		}
	}
	if err := sc.Err(); err != nil {
		die(out, "%v", err)
	}
	endStream()
	if os.Getenv("PLAUSIBILITY_TIMING") != "" {
		elapsed := time.Since(t0)
		fmt.Fprintf(os.Stderr, "%d samples in %v (%.0f ns/sample incl. parsing and output encoding)\n", samples, elapsed,
			float64(elapsed.Nanoseconds())/float64(max(samples, 1)))
	}
}
