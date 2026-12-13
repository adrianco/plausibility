package core

import (
	"errors"
	"fmt"
	"math"
	"slices"
)

// Kind is the metric kind.
type Kind uint8

const (
	KindGauge Kind = iota
	KindCounter
	KindDelta
)

var kindNames = [...]string{"gauge", "counter", "delta"}

func (k Kind) String() string {
	if int(k) < len(kindNames) {
		return kindNames[k]
	}
	return "invalid"
}

// ParseKind parses gauge, counter or delta.
func ParseKind(s string) (Kind, bool) {
	for i, n := range kindNames {
		if n == s {
			return Kind(i), true
		}
	}
	return 0, false
}

// SeriesConfig is the per-series configuration (section 2.3).
type SeriesConfig struct {
	Kind               Kind
	Min                float64
	Max                float64
	MaxStep            float64
	ExpectedIntervalNs int64
	StaleFactor        uint32
	InfrequentFactor   uint32
	LagFloorNs         int64
	LagFactor          uint32
	FutureToleranceNs  int64
	Budget             uint32
	WindowNs           int64
	SampleKeep         uint32
	Warmup             uint32
}

// DefaultSeriesConfig returns the defaults of section 2.3.
func DefaultSeriesConfig() SeriesConfig {
	return SeriesConfig{
		Kind:               KindGauge,
		Min:                math.Inf(-1),
		Max:                math.Inf(1),
		MaxStep:            math.Inf(1),
		ExpectedIntervalNs: 10_000_000_000,
		StaleFactor:        3,
		InfrequentFactor:   2,
		LagFloorNs:         2_000_000_000,
		LagFactor:          4,
		FutureToleranceNs:  1_000_000_000,
		Budget:             100,
		WindowNs:           1_000_000_000,
		SampleKeep:         16,
		Warmup:             4,
	}
}

// SeriesEntry is a configuration plus cold-path results for one series.
type SeriesEntry struct {
	Config SeriesConfig
	// ColdFlags are cold-path hazard bits; only FlagColdMask bits are used.
	ColdFlags uint16
	// ColdValidUntilNs: cold flags apply while now < ColdValidUntilNs.
	ColdValidUntilNs int64
}

// DefaultSeriesEntry is the default configuration with no cold results.
func DefaultSeriesEntry() SeriesEntry {
	return SeriesEntry{Config: DefaultSeriesConfig(), ColdValidUntilNs: math.MinInt64}
}

// DefaultMaxSeries is the default cardinality cap.
const DefaultMaxSeries = 1 << 20

// TableSpec describes a threshold table. Series entries are fully resolved
// (overrides already merged with the default).
type TableSpec struct {
	Version      uint16
	MaxSeries    uint64
	GlobalBudget uint32
	ColdEnabled  bool
	Default      SeriesEntry
	Series       map[uint64]SeriesEntry
	// Classes are configuration classes (revision 6), resolved after the
	// per-series entry and before the default.
	Classes map[uint32]SeriesEntry
	// Clusters maps series ids to template cluster ids (revision 7, section
	// 2.2b): every series of a cluster is processed as its representative,
	// the smallest series id mapped to the same cluster.
	Clusters map[uint64]uint32
}

// DefaultTableSpec returns a table spec with the defaults of section 2.3.
func DefaultTableSpec(version uint16) TableSpec {
	return TableSpec{Version: version, MaxSeries: DefaultMaxSeries, GlobalBudget: math.MaxUint32, Default: DefaultSeriesEntry()}
}

// ErrInvalidTable is wrapped by table validation errors.
var ErrInvalidTable = errors.New("invalid threshold table")

func checkConfig(c *SeriesConfig) string {
	switch {
	case c.WindowNs <= 0:
		return "window_ns <= 0"
	case c.ExpectedIntervalNs <= 0:
		return "expected_interval_ns <= 0"
	case c.SampleKeep == 0:
		return "sample_keep == 0"
	case c.Budget == 0:
		return "budget == 0"
	case math.IsNaN(c.Min) || math.IsNaN(c.Max) || math.IsNaN(c.MaxStep):
		return "NaN bound"
	case c.Min > c.Max:
		return "min > max"
	}
	return ""
}

// Table is an immutable threshold table with a version (section 2.3).
type Table struct {
	version      uint16
	maxSeries    uint64
	globalBudget uint32
	coldEnabled  bool
	def          SeriesEntry
	ids          []uint64
	entries      []SeriesEntry
	slots        []uint32 // 0 empty, else entry index + 1
	mask         uint64
	classIDs     []uint32 // sorted
	classes      []SeriesEntry
	// Template clusters (revision 7): for each mapped series whose
	// representative is another series, its id and representative, indexed
	// by repSlots (0 empty, else index + 1). Precomputed so Rep is one probe.
	repIDs   []uint64
	reps     []uint64
	repSlots []uint32
	repMask  uint64
}

// NewTable validates spec and builds a table.
func NewTable(spec TableSpec) (*Table, error) {
	if spec.MaxSeries == 0 {
		return nil, fmt.Errorf("%w: max_series == 0", ErrInvalidTable)
	}
	if m := checkConfig(&spec.Default.Config); m != "" {
		return nil, fmt.Errorf("%w: default: %s", ErrInvalidTable, m)
	}
	t := &Table{version: spec.Version, maxSeries: spec.MaxSeries, globalBudget: spec.GlobalBudget,
		coldEnabled: spec.ColdEnabled, def: spec.Default}
	t.def.ColdFlags &= FlagColdMask
	ids := make([]uint64, 0, len(spec.Series))
	for id := range spec.Series {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	t.ids = ids
	t.entries = make([]SeriesEntry, len(ids))
	for i, id := range ids {
		e := spec.Series[id]
		if m := checkConfig(&e.Config); m != "" {
			return nil, fmt.Errorf("%w: series %d: %s", ErrInvalidTable, id, m)
		}
		e.ColdFlags &= FlagColdMask
		t.entries[i] = e
	}
	for c := range spec.Classes {
		t.classIDs = append(t.classIDs, c)
	}
	slices.Sort(t.classIDs)
	for _, c := range t.classIDs {
		e := spec.Classes[c]
		if m := checkConfig(&e.Config); m != "" {
			return nil, fmt.Errorf("%w: class %d: %s", ErrInvalidTable, c, m)
		}
		e.ColdFlags &= FlagColdMask
		t.classes = append(t.classes, e)
	}
	n := 2
	for n < 2*len(ids) {
		n <<= 1
	}
	t.slots, t.mask = buildIndex(ids)
	// Clusters: the representative of a cluster is its smallest series id.
	if len(spec.Clusters) > 0 {
		type member struct {
			cluster uint32
			id      uint64
		}
		ms := make([]member, 0, len(spec.Clusters))
		for id, c := range spec.Clusters {
			ms = append(ms, member{c, id})
		}
		slices.SortFunc(ms, func(a, b member) int {
			if a.cluster != b.cluster {
				if a.cluster < b.cluster {
					return -1
				}
				return 1
			}
			if a.id < b.id {
				return -1
			}
			if a.id > b.id {
				return 1
			}
			return 0
		})
		for k := 0; k < len(ms); {
			j := k + 1
			for j < len(ms) && ms[j].cluster == ms[k].cluster {
				t.repIDs = append(t.repIDs, ms[j].id)
				t.reps = append(t.reps, ms[k].id)
				j++
			}
			k = j
		}
	}
	t.repSlots, t.repMask = buildIndex(t.repIDs)
	return t, nil
}

// buildIndex returns a linear-probing index over ids, at most half full:
// slot value 0 is empty, else the key's index + 1.
func buildIndex(ids []uint64) ([]uint32, uint64) {
	n := 2
	for n < 2*len(ids) {
		n <<= 1
	}
	slots := make([]uint32, n)
	mask := uint64(n - 1)
	for i, id := range ids {
		h := mix(id) & mask
		for slots[h] != 0 {
			h = (h + 1) & mask
		}
		slots[h] = uint32(i + 1)
	}
	return slots, mask
}

// Rep is the effective series id of id (section 2.2b, revision 7): the
// representative of its template cluster, the smallest series id mapped to
// the same cluster; id itself when the table does not map it.
func (t *Table) Rep(id uint64) uint64 {
	if len(t.reps) == 0 {
		return id
	}
	h := mix(id) & t.repMask
	for {
		s := t.repSlots[h]
		if s == 0 {
			return id
		}
		if t.repIDs[s-1] == id {
			return t.reps[s-1]
		}
		h = (h + 1) & t.repMask
	}
}

// MustTable is NewTable that panics on error.
func MustTable(spec TableSpec) *Table {
	t, err := NewTable(spec)
	if err != nil {
		panic(err)
	}
	return t
}

// Version is the table's threshold_version.
func (t *Table) Version() uint16 { return t.version }

// MaxSeries is the cardinality cap.
func (t *Table) MaxSeries() uint64 { return t.maxSeries }

// GlobalBudget is the global per-window budget.
func (t *Table) GlobalBudget() uint32 { return t.globalBudget }

// ColdEnabled reports whether the cold path is enabled.
func (t *Table) ColdEnabled() bool { return t.coldEnabled }

// Default is the default entry.
func (t *Table) Default() *SeriesEntry { return &t.def }

// Lookup resolves the entry for a series and configuration class: the
// per-series entry, else the class entry, else the default (section 2.3).
func (t *Table) Lookup(id uint64, class uint32) *SeriesEntry {
	if len(t.ids) == 0 {
		return t.classEntry(class)
	}
	h := mix(id) & t.mask
	for {
		s := t.slots[h]
		if s == 0 {
			return t.classEntry(class)
		}
		if t.ids[s-1] == id {
			return &t.entries[s-1]
		}
		h = (h + 1) & t.mask
	}
}

func (t *Table) classEntry(class uint32) *SeriesEntry {
	// A class entry applies whenever present, including for class 0 (the
	// Lean model: classes.getD cls default); a class without one uses the default.
	if len(t.classIDs) == 0 {
		return &t.def
	}
	if i, ok := slices.BinarySearch(t.classIDs, class); ok {
		return &t.classes[i]
	}
	return &t.def
}

// coldBits returns the cold-path bits of a verdict at time now (section 8).
func (t *Table) coldBits(e *SeriesEntry, now int64) uint16 {
	var f uint16
	if now < e.ColdValidUntilNs {
		f = e.ColdFlags
	}
	if t.coldEnabled && now >= e.ColdValidUntilNs {
		f |= FlagUnchecked
	}
	return f
}
