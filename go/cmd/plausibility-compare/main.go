// Command plausibility-compare compares two output.jsonl files (formats.md)
// record by record, parsed field by field, with f64 compared by bit pattern
// (all NaNs equal). {"kind":"end"} lines split batch-mode files into streams,
// which are compared pairwise.
//
// Usage: plausibility-compare <left.jsonl> <right.jsonl> [max-reports]
// Exit status 0 if identical, 1 if any stream diverges.
package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"math"
	"os"
	"strconv"

	"github.com/adrianco/plausibility/go/internal/corpus"
)

type field struct {
	name string
	kind byte // 'u' u64/int, 'f' f64, 's' string, 'j' raw json compared canonically
}

var fieldsByKind = map[string][]field{
	"sample":  {{"series", 'u'}, {"event_ns", 'u'}, {"arrival_ns", 'u'}, {"seq", 'u'}, {"value", 'f'}},
	"run":     {{"series", 'u'}, {"value", 'f'}, {"count", 'u'}, {"first_ns", 'u'}, {"last_ns", 'u'}},
	"summary": {{"series", 'u'}, {"count", 'u'}, {"sum", 'f'}, {"min", 'f'}, {"max", 'f'}, {"last", 'f'}, {"first_ns", 'u'}, {"last_ns", 'u'}, {"sketch", 'j'}},
	"missing": {{"series", 'u'}, {"deadline_ns", 'u'}},
}

var verdictFields = []field{{"confidence", 'u'}, {"action", 's'}, {"flags", 'u'}, {"suppressed", 'u'}, {"lag_ms", 'u'},
	{"format_version", 'u'}, {"rung", 's'}, {"threshold_version", 'u'}}

func intText(raw json.RawMessage) string {
	raw = bytes.TrimSpace(raw)
	if len(raw) >= 2 && raw[0] == '"' {
		raw = raw[1 : len(raw)-1]
	}
	if v, err := strconv.ParseInt(string(raw), 10, 64); err == nil {
		return strconv.FormatInt(v, 10)
	}
	if v, err := strconv.ParseUint(string(raw), 10, 64); err == nil {
		return strconv.FormatUint(v, 10)
	}
	return string(raw)
}

func canon(raw json.RawMessage) string {
	var v any
	d := json.NewDecoder(bytes.NewReader(raw))
	d.UseNumber()
	if d.Decode(&v) != nil {
		return string(raw)
	}
	b, _ := json.Marshal(v)
	return string(b)
}

func eqField(f field, a, b json.RawMessage) bool {
	switch f.kind {
	case 'u':
		return intText(a) == intText(b)
	case 'f':
		x, e1 := corpus.ParseF64(a)
		y, e2 := corpus.ParseF64(b)
		if e1 != nil || e2 != nil {
			return false
		}
		return (math.IsNaN(x) && math.IsNaN(y)) || math.Float64bits(x) == math.Float64bits(y)
	case 's':
		return string(bytes.TrimSpace(a)) == string(bytes.TrimSpace(b))
	default:
		return canon(a) == canon(b)
	}
}

// diff returns "" if equal, else the first differing field.
func diff(a, b []byte) string {
	var ma, mb map[string]json.RawMessage
	if json.Unmarshal(a, &ma) != nil || json.Unmarshal(b, &mb) != nil {
		return "<unparseable>"
	}
	var ka, kb string
	json.Unmarshal(ma["kind"], &ka)
	json.Unmarshal(mb["kind"], &kb)
	if ka != kb {
		return "kind"
	}
	for _, f := range fieldsByKind[ka] {
		if !eqField(f, ma[f.name], mb[f.name]) {
			return f.name
		}
	}
	var va, vb map[string]json.RawMessage
	json.Unmarshal(ma["verdict"], &va)
	json.Unmarshal(mb["verdict"], &vb)
	for _, f := range verdictFields {
		if !eqField(f, va[f.name], vb[f.name]) {
			return "verdict." + f.name
		}
	}
	return ""
}

func readStreams(path string) [][][]byte {
	fh, err := os.Open(path)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	defer fh.Close()
	sc := bufio.NewScanner(fh)
	sc.Buffer(make([]byte, 1<<20), 1<<30)
	streams := [][][]byte{nil}
	for sc.Scan() {
		line := bytes.TrimSpace(sc.Bytes())
		if len(line) == 0 {
			continue
		}
		if bytes.Contains(line, []byte(`"kind":"end"`)) {
			streams = append(streams, nil)
			continue
		}
		streams[len(streams)-1] = append(streams[len(streams)-1], append([]byte(nil), line...))
	}
	if len(streams[len(streams)-1]) == 0 && len(streams) > 1 {
		streams = streams[:len(streams)-1]
	}
	return streams
}

func main() {
	if len(os.Args) < 3 {
		fmt.Fprintln(os.Stderr, "usage: plausibility-compare <left.jsonl> <right.jsonl> [max-reports]")
		os.Exit(2)
	}
	maxReports := 3
	if len(os.Args) > 3 {
		maxReports, _ = strconv.Atoi(os.Args[3])
	}
	l, r := readStreams(os.Args[1]), readStreams(os.Args[2])
	if len(l) != len(r) {
		fmt.Printf("stream count differs: %d vs %d\n", len(l), len(r))
	}
	ok, bad, recs := 0, 0, 0
	for i := 0; i < min(len(l), len(r)); i++ {
		a, b := l[i], r[i]
		recs += len(a)
		d, at := "", -1
		for j := 0; j < min(len(a), len(b)); j++ {
			if d = diff(a[j], b[j]); d != "" {
				at = j
				break
			}
		}
		if at < 0 && len(a) != len(b) {
			at, d = min(len(a), len(b)), "<length>"
		}
		if at < 0 {
			ok++
			continue
		}
		bad++
		if bad <= maxReports {
			fmt.Printf("stream %d: DIVERGE at record %d field %s (%d vs %d records)\n", i, at, d, len(a), len(b))
			for k := max(0, at-3); k < at; k++ {
				fmt.Printf("   ctx: %s\n", a[k])
			}
			if at < len(a) {
				fmt.Printf("  left: %s\n", a[at])
			}
			if at < len(b) {
				fmt.Printf(" right: %s\n", b[at])
			}
		}
	}
	fmt.Printf("streams: %d match, %d diverge, %d records\n", ok, bad, recs)
	if bad > 0 || len(l) != len(r) {
		os.Exit(1)
	}
}
