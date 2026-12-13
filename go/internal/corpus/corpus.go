// Package corpus reads and writes the JSON Lines stream formats of
// docs/spec/formats.md for the Go hot path.
package corpus

import (
	"bytes"
	"encoding/json"
	"fmt"
	"math"
	"slices"
	"strconv"

	"github.com/adrianco/plausibility/go/core"
)

// EventKind is the kind of an input line.
type EventKind uint8

const (
	EvConfig EventKind = iota
	EvSample
	EvTick
	EvFlush
	EvEnd
	EvRetire
)

// Event is one parsed input line. For EvConfig, Spec holds the table and
// Err a validation or decoding problem with it.
type Event struct {
	Kind   EventKind
	Sample core.Sample
	NowNs  int64
	Spec   core.TableSpec
}

// ParseF64 parses a formats.md f64: a JSON number (correctly rounded) or
// one of "NaN", "+Inf", "-Inf".
func ParseF64(raw []byte) (float64, error) {
	raw = bytes.TrimSpace(raw)
	if len(raw) > 0 && raw[0] == '"' {
		switch string(raw) {
		case `"NaN"`:
			return math.NaN(), nil
		case `"+Inf"`:
			return math.Inf(1), nil
		case `"-Inf"`:
			return math.Inf(-1), nil
		}
		return 0, fmt.Errorf("invalid f64 string %s", raw)
	}
	return strconv.ParseFloat(string(raw), 64)
}

// ParseU64 parses a u64 given as a decimal string (or a JSON number).
func ParseU64(raw []byte) (uint64, error) {
	raw = bytes.TrimSpace(raw)
	if len(raw) >= 2 && raw[0] == '"' {
		raw = raw[1 : len(raw)-1]
	}
	return strconv.ParseUint(string(raw), 10, 64)
}

// ParseI64 parses an integer JSON number (an integral float form is accepted).
func ParseI64(raw []byte) (int64, error) {
	raw = bytes.TrimSpace(raw)
	if v, err := strconv.ParseInt(string(raw), 10, 64); err == nil {
		return v, nil
	}
	f, err := strconv.ParseFloat(string(raw), 64)
	if err != nil || f != math.Trunc(f) || f < -9.223372036854775808e18 || f >= 9.223372036854775808e18 {
		return 0, fmt.Errorf("invalid i64 %s", raw)
	}
	return int64(f), nil
}

func parseU32(raw []byte) (uint32, error) {
	v, err := ParseI64(raw)
	if err != nil || v < 0 || v > math.MaxUint32 {
		return 0, fmt.Errorf("invalid u32 %s", raw)
	}
	return uint32(v), nil
}

type rawLine struct {
	Kind      string          `json:"kind"`
	Series    json.RawMessage `json:"series"`
	EventNs   json.RawMessage `json:"event_ns"`
	ArrivalNs json.RawMessage `json:"arrival_ns"`
	Seq       json.RawMessage `json:"seq"`
	Value     json.RawMessage `json:"value"`
	NowNs     json.RawMessage `json:"now_ns"`
	StartNs   json.RawMessage `json:"start_ns"`
	Class     json.RawMessage `json:"class"`
}

// ParseInputLine parses one input.jsonl line.
func ParseInputLine(line []byte) (Event, error) {
	var ev Event
	var r rawLine
	if err := json.Unmarshal(line, &r); err != nil {
		return ev, err
	}
	var err error
	switch r.Kind {
	case "sample":
		ev.Kind = EvSample
		s := &ev.Sample
		if s.Series, err = ParseU64(r.Series); err != nil {
			return ev, err
		}
		if s.EventNs, err = ParseI64(r.EventNs); err != nil {
			return ev, err
		}
		if s.ArrivalNs, err = ParseI64(r.ArrivalNs); err != nil {
			return ev, err
		}
		if len(r.Seq) > 0 {
			if s.Seq, err = ParseU64(r.Seq); err != nil {
				return ev, err
			}
		}
		if s.Value, err = ParseF64(r.Value); err != nil {
			return ev, err
		}
		if len(r.StartNs) > 0 {
			if s.StartNs, err = ParseI64(r.StartNs); err != nil {
				return ev, err
			}
		}
		if len(r.Class) > 0 {
			if s.Class, err = parseU32(r.Class); err != nil {
				return ev, err
			}
		}
	case "retire":
		ev.Kind = EvRetire
		ev.Sample.Series, err = ParseU64(r.Series)
	case "tick":
		ev.Kind = EvTick
		ev.NowNs, err = ParseI64(r.NowNs)
	case "flush":
		ev.Kind = EvFlush
	case "end":
		ev.Kind = EvEnd
	case "config":
		ev.Kind = EvConfig
		ev.Spec, err = ParseConfig(line)
	default:
		err = fmt.Errorf("unknown kind %q", r.Kind)
	}
	return ev, err
}

// ApplyOverride sets the fields named in o on e.
func ApplyOverride(e *core.SeriesEntry, o map[string]json.RawMessage) error {
	c := &e.Config
	for k, v := range o {
		var err error
		switch k {
		case "kind":
			var s string
			if err = json.Unmarshal(v, &s); err == nil {
				var ok bool
				if c.Kind, ok = core.ParseKind(s); !ok {
					err = fmt.Errorf("kind: %q", s)
				}
			}
		case "min":
			c.Min, err = ParseF64(v)
		case "max":
			c.Max, err = ParseF64(v)
		case "max_step":
			c.MaxStep, err = ParseF64(v)
		case "expected_interval_ns":
			c.ExpectedIntervalNs, err = ParseI64(v)
		case "stale_factor":
			c.StaleFactor, err = parseU32(v)
		case "infrequent_factor":
			c.InfrequentFactor, err = parseU32(v)
		case "lag_floor_ns":
			c.LagFloorNs, err = ParseI64(v)
		case "lag_factor":
			c.LagFactor, err = parseU32(v)
		case "future_tolerance_ns":
			c.FutureToleranceNs, err = ParseI64(v)
		case "budget":
			c.Budget, err = parseU32(v)
		case "window_ns":
			c.WindowNs, err = ParseI64(v)
		case "sample_keep":
			c.SampleKeep, err = parseU32(v)
		case "warmup":
			c.Warmup, err = parseU32(v)
		case "cold_flags":
			var x uint32
			if x, err = parseU32(v); err == nil && x > 0xffff {
				err = fmt.Errorf("cold_flags out of range")
			}
			e.ColdFlags = uint16(x)
		case "cold_valid_until_ns":
			e.ColdValidUntilNs, err = ParseI64(v)
		}
		if err != nil {
			return fmt.Errorf("%s: %w", k, err)
		}
	}
	return nil
}

// ParseConfig parses a config line into a table spec (overrides resolved
// against the stream's default, which itself overrides the built-in one).
func ParseConfig(line []byte) (core.TableSpec, error) {
	spec := core.DefaultTableSpec(1)
	var o map[string]json.RawMessage
	if err := json.Unmarshal(line, &o); err != nil {
		return spec, err
	}
	v, ok := o["threshold_version"]
	if !ok {
		return spec, fmt.Errorf("missing threshold_version")
	}
	ver, err := ParseI64(v)
	if err != nil || ver < 0 || ver > 65535 {
		return spec, fmt.Errorf("threshold_version")
	}
	spec.Version = uint16(ver)
	if v, ok := o["max_series"]; ok {
		if spec.MaxSeries, err = ParseU64(v); err != nil {
			return spec, err
		}
	}
	if v, ok := o["global_budget"]; ok {
		if spec.GlobalBudget, err = parseU32(v); err != nil {
			return spec, err
		}
	}
	if v, ok := o["cold_enabled"]; ok {
		if err = json.Unmarshal(v, &spec.ColdEnabled); err != nil {
			return spec, err
		}
	}
	if v, ok := o["default"]; ok {
		var d map[string]json.RawMessage
		if err = json.Unmarshal(v, &d); err != nil {
			return spec, err
		}
		if err = ApplyOverride(&spec.Default, d); err != nil {
			return spec, err
		}
	}
	if v, ok := o["classes"]; ok {
		var m map[string]map[string]json.RawMessage
		if err = json.Unmarshal(v, &m); err != nil {
			return spec, err
		}
		spec.Classes = make(map[uint32]core.SeriesEntry, len(m))
		for k, ov := range m {
			id, err := strconv.ParseUint(k, 10, 32)
			if err != nil {
				return spec, fmt.Errorf("class key %q", k)
			}
			e := spec.Default
			if err = ApplyOverride(&e, ov); err != nil {
				return spec, err
			}
			spec.Classes[uint32(id)] = e
		}
	}
	if v, ok := o["clusters"]; ok {
		var m map[string]json.RawMessage
		if err = json.Unmarshal(v, &m); err != nil {
			return spec, err
		}
		spec.Clusters = make(map[uint64]uint32, len(m))
		for k, cv := range m {
			id, err := strconv.ParseUint(k, 10, 64)
			if err != nil {
				return spec, fmt.Errorf("clusters key %q", k)
			}
			c, err := parseU32(cv)
			if err != nil {
				return spec, fmt.Errorf("cluster id: %w", err)
			}
			spec.Clusters[id] = c
		}
	}
	if v, ok := o["series"]; ok {
		var m map[string]map[string]json.RawMessage
		if err = json.Unmarshal(v, &m); err != nil {
			return spec, err
		}
		spec.Series = make(map[uint64]core.SeriesEntry, len(m))
		for k, ov := range m {
			id, err := strconv.ParseUint(k, 10, 64)
			if err != nil {
				return spec, fmt.Errorf("series key %q", k)
			}
			e := spec.Default
			if err = ApplyOverride(&e, ov); err != nil {
				return spec, err
			}
			spec.Series[id] = e
		}
	}
	return spec, nil
}

// AppendF64 appends a formats.md f64.
func AppendF64(b []byte, v float64) []byte {
	switch {
	case math.IsNaN(v):
		return append(b, `"NaN"`...)
	case math.IsInf(v, 1):
		return append(b, `"+Inf"`...)
	case math.IsInf(v, -1):
		return append(b, `"-Inf"`...)
	}
	n := len(b)
	if a := math.Abs(v); a != 0 && (a < 1e-6 || a >= 1e21) {
		b = strconv.AppendFloat(b, v, 'e', -1, 64)
	} else {
		b = strconv.AppendFloat(b, v, 'f', -1, 64)
	}
	if bytes.IndexAny(b[n:], ".e") < 0 {
		b = append(b, ".0"...)
	}
	return b
}

func appendU64Str(b []byte, v uint64) []byte {
	b = append(b, '"')
	b = strconv.AppendUint(b, v, 10)
	return append(b, '"')
}

// AppendRecord appends one output.jsonl line (without newline).
func AppendRecord(b []byte, r *core.Record) []byte {
	switch r.Kind {
	case core.RecordSample:
		s := &r.Sample
		b = append(b, `{"kind":"sample","series":`...)
		b = appendU64Str(b, s.Series)
		b = append(b, `,"event_ns":`...)
		b = strconv.AppendInt(b, s.EventNs, 10)
		b = append(b, `,"arrival_ns":`...)
		b = strconv.AppendInt(b, s.ArrivalNs, 10)
		b = append(b, `,"seq":`...)
		b = appendU64Str(b, s.Seq)
		b = append(b, `,"value":`...)
		b = AppendF64(b, s.Value)
	case core.RecordRun:
		b = append(b, `{"kind":"run","series":`...)
		b = appendU64Str(b, r.Series)
		b = append(b, `,"value":`...)
		b = AppendF64(b, r.Value)
		b = append(b, `,"count":`...)
		b = strconv.AppendUint(b, r.Count, 10)
		b = append(b, `,"first_ns":`...)
		b = strconv.AppendInt(b, r.FirstNs, 10)
		b = append(b, `,"last_ns":`...)
		b = strconv.AppendInt(b, r.LastNs, 10)
	case core.RecordSummary:
		b = append(b, `{"kind":"summary","series":`...)
		b = appendU64Str(b, r.Series)
		b = append(b, `,"count":`...)
		b = strconv.AppendUint(b, r.Count, 10)
		b = append(b, `,"sum":`...)
		b = AppendF64(b, r.Sum)
		b = append(b, `,"min":`...)
		b = AppendF64(b, r.Min)
		b = append(b, `,"max":`...)
		b = AppendF64(b, r.Max)
		b = append(b, `,"last":`...)
		b = AppendF64(b, r.Last)
		b = append(b, `,"first_ns":`...)
		b = strconv.AppendInt(b, r.FirstNs, 10)
		b = append(b, `,"last_ns":`...)
		b = strconv.AppendInt(b, r.LastNs, 10)
		sk := r.Sketch
		b = append(b, `,"sketch":{"zero":`...)
		b = strconv.AppendUint(b, uint64(sk.Zero), 10)
		b = append(b, `,"negative":`...)
		b = strconv.AppendUint(b, uint64(sk.Negative), 10)
		b = append(b, `,"nonfinite":`...)
		b = strconv.AppendUint(b, uint64(sk.Nonfinite), 10)
		b = append(b, `,"bins":[`...)
		for i := 0; i < sk.Len(); i++ {
			ix, c := sk.Bin(i)
			if i > 0 {
				b = append(b, ',')
			}
			b = append(b, '[')
			b = strconv.AppendUint(b, uint64(ix), 10)
			b = append(b, ',')
			b = strconv.AppendUint(b, uint64(c), 10)
			b = append(b, ']')
		}
		b = append(b, "]}"...)
	case core.RecordMissing:
		b = append(b, `{"kind":"missing","series":`...)
		b = appendU64Str(b, r.Series)
		b = append(b, `,"deadline_ns":`...)
		b = strconv.AppendInt(b, r.DeadlineNs, 10)
	}
	v := &r.Verdict
	b = append(b, `,"verdict":{"confidence":`...)
	b = strconv.AppendUint(b, uint64(v.Confidence), 10)
	b = append(b, `,"action":"`...)
	b = append(b, v.Action.String()...)
	b = append(b, `","flags":`...)
	b = strconv.AppendUint(b, uint64(v.Flags), 10)
	b = append(b, `,"suppressed":`...)
	b = strconv.AppendUint(b, uint64(v.Suppressed), 10)
	b = append(b, `,"lag_ms":`...)
	b = strconv.AppendUint(b, uint64(v.LagMs), 10)
	b = append(b, `,"format_version":`...)
	b = strconv.AppendUint(b, uint64(v.FormatVersion), 10)
	b = append(b, `,"rung":"`...)
	b = append(b, v.Rung.String()...)
	b = append(b, `","threshold_version":`...)
	b = strconv.AppendUint(b, uint64(v.ThresholdVersion), 10)
	return append(b, "}}"...)
}

// AppendConfig appends a formats.md "config" line (without newline) for spec:
// the default in full, and every class and series entry in full (an entry
// that names every field resolves to itself), with cold_flags and
// cold_valid_until_ns only where set. ParseConfig reads it back to an equal
// spec.
func AppendConfig(b []byte, spec *core.TableSpec) []byte {
	b = append(b, `{"kind":"config","threshold_version":`...)
	b = strconv.AppendUint(b, uint64(spec.Version), 10)
	b = append(b, `,"max_series":`...)
	b = strconv.AppendUint(b, spec.MaxSeries, 10)
	b = append(b, `,"global_budget":`...)
	b = strconv.AppendUint(b, uint64(spec.GlobalBudget), 10)
	b = append(b, `,"cold_enabled":`...)
	b = strconv.AppendBool(b, spec.ColdEnabled)
	b = append(b, `,"default":`...)
	b = appendEntry(b, &spec.Default, false)
	b = append(b, `,"series":{`...)
	ids := make([]uint64, 0, len(spec.Series))
	for id := range spec.Series {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	for i, id := range ids {
		if i > 0 {
			b = append(b, ',')
		}
		b = appendU64Str(b, id)
		b = append(b, ':')
		e := spec.Series[id]
		b = appendEntry(b, &e, true)
	}
	b = append(b, '}')
	if len(spec.Classes) > 0 {
		cls := make([]uint32, 0, len(spec.Classes))
		for c := range spec.Classes {
			cls = append(cls, c)
		}
		slices.Sort(cls)
		b = append(b, `,"classes":{`...)
		for i, c := range cls {
			if i > 0 {
				b = append(b, ',')
			}
			b = appendU64Str(b, uint64(c))
			b = append(b, ':')
			e := spec.Classes[c]
			b = appendEntry(b, &e, true)
		}
		b = append(b, '}')
	}
	return append(b, '}')
}

func appendEntry(b []byte, e *core.SeriesEntry, cold bool) []byte {
	c := &e.Config
	b = append(b, `{"kind":"`...)
	b = append(b, c.Kind.String()...)
	b = append(b, `","min":`...)
	b = AppendF64(b, c.Min)
	b = append(b, `,"max":`...)
	b = AppendF64(b, c.Max)
	b = append(b, `,"max_step":`...)
	b = AppendF64(b, c.MaxStep)
	b = append(b, `,"expected_interval_ns":`...)
	b = strconv.AppendInt(b, c.ExpectedIntervalNs, 10)
	b = append(b, `,"stale_factor":`...)
	b = strconv.AppendUint(b, uint64(c.StaleFactor), 10)
	b = append(b, `,"infrequent_factor":`...)
	b = strconv.AppendUint(b, uint64(c.InfrequentFactor), 10)
	b = append(b, `,"lag_floor_ns":`...)
	b = strconv.AppendInt(b, c.LagFloorNs, 10)
	b = append(b, `,"lag_factor":`...)
	b = strconv.AppendUint(b, uint64(c.LagFactor), 10)
	b = append(b, `,"future_tolerance_ns":`...)
	b = strconv.AppendInt(b, c.FutureToleranceNs, 10)
	b = append(b, `,"budget":`...)
	b = strconv.AppendUint(b, uint64(c.Budget), 10)
	b = append(b, `,"window_ns":`...)
	b = strconv.AppendInt(b, c.WindowNs, 10)
	b = append(b, `,"sample_keep":`...)
	b = strconv.AppendUint(b, uint64(c.SampleKeep), 10)
	b = append(b, `,"warmup":`...)
	b = strconv.AppendUint(b, uint64(c.Warmup), 10)
	if cold && e.ColdFlags != 0 {
		b = append(b, `,"cold_flags":`...)
		b = strconv.AppendUint(b, uint64(e.ColdFlags), 10)
	}
	if cold && e.ColdValidUntilNs != math.MinInt64 {
		b = append(b, `,"cold_valid_until_ns":`...)
		b = strconv.AppendInt(b, e.ColdValidUntilNs, 10)
	}
	return append(b, '}')
}
