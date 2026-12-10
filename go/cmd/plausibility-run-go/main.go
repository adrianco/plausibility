// Command plausibility-run-go runs the Go hot path over an input.jsonl stream
// (docs/spec/formats.md) and writes output.jsonl to stdout.
//
// Usage: plausibility-run-go [input.jsonl] > output.jsonl   (stdin if omitted)
//
// Batch mode: a line {"kind":"end"} ends one stream; it is echoed, and the
// next line starts a new stream with its own config.
package main

import (
	"bufio"
	"fmt"
	"io"
	"os"
	"time"

	"github.com/adrianco/plausibility/go/core"
	"github.com/adrianco/plausibility/go/internal/corpus"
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

func main() {
	var in io.Reader = os.Stdin
	if len(os.Args) > 1 && os.Args[1] != "-" {
		f, err := os.Open(os.Args[1])
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		defer f.Close()
		in = f
	}
	out := &writer{w: bufio.NewWriterSize(os.Stdout, 1<<20)}
	defer out.w.Flush()
	sc := bufio.NewScanner(in)
	sc.Buffer(make([]byte, 1<<20), 1<<30)
	var stream []corpus.Event
	lineNo := 0
	var samples int
	var elapsed time.Duration
	runStream := func() {
		if len(stream) == 0 {
			return
		}
		t0 := time.Now()
		samples += run(stream, out)
		elapsed += time.Since(t0)
		stream = stream[:0]
	}
	for sc.Scan() {
		lineNo++
		line := sc.Bytes()
		if len(line) == 0 {
			continue
		}
		ev, err := corpus.ParseInputLine(line)
		if err != nil {
			if ev.Kind == corpus.EvConfig && len(stream) > 0 {
				// An undecodable later table is rejected like an invalid one.
				ev.Spec.MaxSeries = 0
			} else {
				fmt.Fprintf(os.Stderr, "line %d: %v\n", lineNo, err)
				out.w.Flush()
				os.Exit(1)
			}
		}
		if ev.Kind == corpus.EvEnd {
			runStream()
			out.w.WriteString("{\"kind\":\"end\"}\n")
			continue
		}
		stream = append(stream, ev)
	}
	if err := sc.Err(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	runStream()
	if os.Getenv("PLAUSIBILITY_TIMING") != "" {
		fmt.Fprintf(os.Stderr, "%d samples in %v (%.0f ns/sample incl. output encoding)\n", samples, elapsed,
			float64(elapsed.Nanoseconds())/float64(max(samples, 1)))
	}
}

// run processes one stream. The series capacity is the number of distinct
// series in the stream bounded by the largest max_series of its tables, which
// is behaviourally identical to an unbounded table under the cap rule.
func run(stream []corpus.Event, out *writer) int {
	if stream[0].Kind != corpus.EvConfig {
		fmt.Fprintln(os.Stderr, "stream does not start with a config line")
		os.Exit(1)
	}
	distinct := map[uint64]struct{}{}
	var maxSeries uint64
	for i := range stream {
		switch stream[i].Kind {
		case corpus.EvSample:
			distinct[stream[i].Sample.Series] = struct{}{}
		case corpus.EvConfig:
			maxSeries = max(maxSeries, stream[i].Spec.MaxSeries)
		}
	}
	capacity := uint64(len(distinct))
	capacity = min(capacity, maxSeries)
	t0, err := core.NewTable(stream[0].Spec)
	if err != nil {
		fmt.Fprintf(os.Stderr, "invalid initial table: %v\n", err)
		out.w.Flush()
		os.Exit(1)
	}
	f := core.NewFilterWithCapacity(t0, int(capacity))
	n := 0
	for i := 1; i < len(stream); i++ {
		ev := &stream[i]
		switch ev.Kind {
		case corpus.EvConfig:
			_ = f.PublishSpec(ev.Spec)
		case corpus.EvSample:
			n++
			f.Observe(&ev.Sample, out)
		case corpus.EvTick:
			f.Tick(ev.NowNs, out)
		case corpus.EvFlush:
			f.Flush(out)
		case corpus.EvRetire:
			f.Retire(ev.Sample.Series, out)
		}
	}
	return n
}
