// Package core is the native Go port of the plausibility filter's hot path,
// implementing docs/spec/hot-path.md (revision 6). It mirrors the Rust
// reference crate plausibility-core and must produce output identical to the
// Lean model for every input stream.
//
// The package uses only the standard library, performs no I/O, never reads a
// clock, and does not allocate per Observe in steady state: series state lives
// in tables sized at construction. Values are only compared, classified and
// bit-compared; the two permitted value operations (the max_step subtraction
// and the summary sum) are single IEEE operations with no products, so no
// fused multiply-add can arise (ADR 5).
package core

// Flag bits of the verdict (hot-path.md section 8).
const (
	FlagMissing     uint16 = 1 << 0
	FlagZeroed      uint16 = 1 << 1
	FlagOverflow    uint16 = 1 << 2
	FlagCorrupt     uint16 = 1 << 3
	FlagOutOfOrder  uint16 = 1 << 4
	FlagTooRapid    uint16 = 1 << 5
	FlagInfrequent  uint16 = 1 << 6
	FlagDelayed     uint16 = 1 << 7
	FlagCoordinate  uint16 = 1 << 8
	FlagDegradation uint16 = 1 << 9
	FlagUnchecked   uint16 = 1 << 10
	FlagSummarised  uint16 = 1 << 11

	// FlagHazards is all hazard bits (0 to 9).
	FlagHazards uint16 = 0x03ff
	// FlagColdMask is the bits the cold path may set (1, 3, 8, 9).
	FlagColdMask uint16 = FlagZeroed | FlagCorrupt | FlagCoordinate | FlagDegradation
	// FlagDefined is the bits defined in format version 1.
	FlagDefined uint16 = 0x0fff
)

// FlagNames lists flag names by bit number.
var FlagNames = [12]string{"missing", "zeroed", "overflow", "corrupt", "out_of_order", "too_rapid",
	"infrequent", "delayed", "coordination", "degradation", "unchecked", "summarised"}

// Penalty is the confidence penalty per flag bit (section 8).
var Penalty = [12]uint32{128, 160, 160, 200, 96, 16, 48, 64, 96, 64, 32, 0}

// Confidence returns 255 minus the penalties of the set flags, saturating at 0.
func Confidence(f uint16) uint8 {
	var sum uint32
	for b := 0; b < 12; b++ {
		if f&(1<<b) != 0 {
			sum += Penalty[b]
		}
	}
	if sum >= 255 {
		return 0
	}
	return uint8(255 - sum)
}

// FormatVersion is the verdict format version.
const FormatVersion uint8 = 1

// Action is the verdict action byte.
type Action uint8

const (
	ActionPass Action = iota
	ActionAnnotate
	ActionDedup
	ActionSummarise
	ActionSample
	ActionMissing
)

var actionNames = [...]string{"pass", "annotate", "dedup", "summarise", "sample", "missing"}

func (a Action) String() string {
	if int(a) < len(actionNames) {
		return actionNames[a]
	}
	return "invalid"
}

// ParseAction parses an action name.
func ParseAction(s string) (Action, bool) {
	for i, n := range actionNames {
		if n == s {
			return Action(i), true
		}
	}
	return 0, false
}

// Rung is the spike-ladder rung, ordered pass < dedup < summarise < sample.
type Rung uint8

const (
	RungPass Rung = iota
	RungDedup
	RungSummarise
	RungSample
)

var rungNames = [...]string{"pass", "dedup", "summarise", "sample"}

func (r Rung) String() string {
	if int(r) < len(rungNames) {
		return rungNames[r]
	}
	return "invalid"
}

// ParseRung parses a rung name.
func ParseRung(s string) (Rung, bool) {
	for i, n := range rungNames {
		if n == s {
			return Rung(i), true
		}
	}
	return 0, false
}

func (r Rung) down() Rung {
	if r == RungPass {
		return RungPass
	}
	return r - 1
}

// Sample is an input sample (section 2.1).
type Sample struct {
	Series    uint64
	EventNs   int64
	ArrivalNs int64
	Seq       uint64 // 0 means absent
	Value     float64
	// StartNs is the counter epoch (OTLP startTimeUnixNano of a cumulative
	// sum); 0 means absent (section 6.1a, revision 6).
	StartNs int64
	// Class is the configuration class chosen by the host; 0 is the default.
	Class uint32
}

// Verdict is the 16-byte verdict (section 8, ADR 2).
type Verdict struct {
	Confidence       uint8
	Action           Action
	Flags            uint16
	Suppressed       uint32
	LagMs            uint32
	FormatVersion    uint8
	Rung             Rung
	ThresholdVersion uint16
}

// Bytes serialises the verdict little-endian.
func (v *Verdict) Bytes() [16]byte {
	var b [16]byte
	b[0] = v.Confidence
	b[1] = byte(v.Action)
	b[2], b[3] = byte(v.Flags), byte(v.Flags>>8)
	b[4], b[5], b[6], b[7] = byte(v.Suppressed), byte(v.Suppressed>>8), byte(v.Suppressed>>16), byte(v.Suppressed>>24)
	b[8], b[9], b[10], b[11] = byte(v.LagMs), byte(v.LagMs>>8), byte(v.LagMs>>16), byte(v.LagMs>>24)
	b[12] = v.FormatVersion
	b[13] = byte(v.Rung)
	b[14], b[15] = byte(v.ThresholdVersion), byte(v.ThresholdVersion>>8)
	return b
}

// RecordKind distinguishes output records (section 4).
type RecordKind uint8

const (
	RecordSample RecordKind = iota
	RecordRun
	RecordSummary
	RecordMissing
)

// Record is one output record. The filter reuses a single Record for every
// emission, so a Sink must copy whatever it keeps; Sketch points into the
// filter's summary pool and is valid only during Emit.
type Record struct {
	Kind    RecordKind
	Series  uint64
	Verdict Verdict

	// RecordSample: the sample as received.
	Sample Sample

	// RecordRun: Value, Count, FirstNs, LastNs. RecordSummary: Count, Sum,
	// Min, Max, Last, FirstNs, LastNs, Sketch.
	Value   float64
	Count   uint64
	FirstNs int64
	LastNs  int64
	Sum     float64
	Min     float64
	Max     float64
	Last    float64
	Sketch  *Sketch

	// RecordMissing.
	DeadlineNs int64
}

// AccountsFor returns the samples this record stands for: 1 + suppressed, or
// 0 for Missing.
func (r *Record) AccountsFor() uint64 {
	if r.Kind == RecordMissing {
		return 0
	}
	return 1 + uint64(r.Verdict.Suppressed)
}

// Sink receives output records.
type Sink interface {
	Emit(r *Record)
}

// SinkFunc adapts a function to a Sink.
type SinkFunc func(r *Record)

// Emit calls f(r).
func (f SinkFunc) Emit(r *Record) { f(r) }

// CountingSink discards records, counting them.
type CountingSink struct {
	Records   uint64
	Accounted uint64
}

// Emit counts r.
func (c *CountingSink) Emit(r *Record) {
	c.Records++
	c.Accounted += r.AccountsFor()
}
