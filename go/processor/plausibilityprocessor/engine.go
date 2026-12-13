package plausibilityprocessor

import (
	"context"
	"fmt"
	"math"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/otel/attribute"
	"go.opentelemetry.io/otel/metric"
	"go.uber.org/zap"

	"github.com/adrianco/plausibility/go/core"
)

// Clock supplies arrival times. It is injectable for tests.
type Clock interface{ Now() time.Time }

type wallClock struct{}

func (wallClock) Now() time.Time { return time.Now() }

// Attribute names (ADR 2).
const (
	attrConfidence       = "plausibility.confidence"
	attrFlags            = "plausibility.flags"
	attrAction           = "plausibility.action"
	attrSuppressed       = "plausibility.suppressed"
	attrLagMs            = "plausibility.lag_ms"
	attrRung             = "plausibility.rung"
	attrThresholdVersion = "plausibility.threshold_version"
	attrCount            = "plausibility.count"
	attrMetricName       = "metric.name"

	// Optional inputs stamped by the simulator or a source.
	attrSeriesID = "plausibility.series_id"
	attrClass    = "plausibility.class"
	attrSeq      = "plausibility.seq"
	attrSeqShort = "seq"
	attrArrival  = "plausibility.arrival_unix_nano"
)

// verdictAttrs is the mask of verdict attributes written (Config.VerdictAttributes).
type verdictAttrs uint8

// put writes the selected verdict attributes (ADR 2) into m.
func (a verdictAttrs) put(m pcommon.Map, v *core.Verdict) {
	if a&1 != 0 {
		m.PutInt(attrConfidence, int64(v.Confidence))
	}
	if a&2 != 0 {
		m.PutInt(attrFlags, int64(v.Flags))
	}
	if a&4 != 0 {
		m.PutStr(attrAction, v.Action.String())
	}
	if a&8 != 0 {
		m.PutInt(attrSuppressed, int64(v.Suppressed))
	}
	if a&16 != 0 {
		m.PutInt(attrLagMs, int64(v.LagMs))
	}
	if a&32 != 0 {
		m.PutStr(attrRung, v.Rung.String())
	}
	if a&64 != 0 {
		m.PutInt(attrThresholdVersion, int64(v.ThresholdVersion))
	}
}

// uncheckedVerdict is the fail-open verdict for data the core could not judge (ADR 7).
func uncheckedVerdict(version uint16) core.Verdict {
	return core.Verdict{Confidence: core.Confidence(core.FlagUnchecked), Action: core.ActionPass, Flags: core.FlagUnchecked,
		FormatVersion: core.FormatVersion, Rung: core.RungPass, ThresholdVersion: version}
}

// FNV-1a 64, as crates/plausibility-sim/src/hash.rs.
const (
	fnvOffset = 0xcbf29ce484222325
	fnvPrime  = 0x100000001b3
)

func fnvString(h uint64, s string) uint64 {
	for i := 0; i < len(s); i++ {
		h ^= uint64(s[i])
		h *= fnvPrime
	}
	return h
}

type kv struct{ k, v string }

// hasher computes series ids: FNV-1a 64 over name followed by
// "\x1fkey=value" for each attribute sorted by (key, value), exactly as the
// simulator's series_id. Data point and resource attributes are merged;
// "seq" and "plausibility.*" attributes are excluded (they vary per point or
// are filter outputs).
type hasher struct{ pairs []kv }

func identifying(k string) bool {
	return k != attrSeqShort && !strings.HasPrefix(k, "plausibility.")
}

func (h *hasher) add(m pcommon.Map) {
	m.Range(func(k string, v pcommon.Value) bool {
		if identifying(k) {
			h.pairs = append(h.pairs, kv{k, v.AsString()})
		}
		return true
	})
}

func (h *hasher) sum(name string) uint64 {
	sort.Slice(h.pairs, func(i, j int) bool {
		a, b := h.pairs[i], h.pairs[j]
		return a.k < b.k || (a.k == b.k && a.v < b.v)
	})
	x := fnvString(fnvOffset, name)
	for _, p := range h.pairs {
		x = fnvString(x, "\x1f")
		x = fnvString(x, p.k)
		x = fnvString(x, "=")
		x = fnvString(x, p.v)
	}
	h.pairs = h.pairs[:0]
	return x
}

// SeriesID returns the series id for a metric name and attributes, matching
// the simulator's hash.rs series_id(name, attrs).
func SeriesID(name string, attrs ...pcommon.Map) uint64 {
	var h hasher
	for _, m := range attrs {
		h.add(m)
	}
	return h.sum(name)
}

// u64Attr reads an integer attribute given as int, double or decimal string.
func u64Attr(m pcommon.Map, key string) (uint64, bool) {
	v, ok := m.Get(key)
	if !ok {
		return 0, false
	}
	switch v.Type() {
	case pcommon.ValueTypeInt:
		return uint64(v.Int()), true
	case pcommon.ValueTypeDouble:
		d := v.Double()
		if d >= 0 && d < math.MaxUint64 {
			return uint64(d), true
		}
	case pcommon.ValueTypeStr:
		if x, err := strconv.ParseUint(v.Str(), 10, 64); err == nil {
			return x, true
		}
	}
	return 0, false
}

func seqOf(m pcommon.Map) uint64 {
	if s, ok := u64Attr(m, attrSeq); ok {
		return s
	}
	s, _ := u64Attr(m, attrSeqShort)
	return s
}

// Per-batch counters, flushed to telemetry once per batch: records by
// action, samples accounted for, and samples carrying each flag bit.
type recordCounts struct {
	actions [6]int64
	samples int64
	flagged [len(core.FlagNames)]int64
}

// engine holds one core filter with its lock, the series metadata needed to
// turn records back into OTLP, and self-telemetry. It is shared by the
// metrics and logs adapters (each has its own engine and filter).
type engine struct {
	signal  string
	logger  *zap.Logger
	clock   Clock
	table   *core.Table
	retainF uint32

	mu        sync.Mutex
	f         *core.Filter
	counts    recordCounts
	panics    int64
	retired   int64
	lastSweep int64

	// replay is set with use_arrival_attribute: time is then driven only by
	// the arrival attributes in the data (dataNow, the latest seen), never by
	// the wall clock, so that a replay of recorded traffic is deterministic
	// and a tick cannot jump the filter to wall time (which would report
	// every replayed series missing and every later sample delayed).
	replay  bool
	dataNow int64

	// gone remembers series retired by timeout after their Missing record
	// and before their return, so that the returning sample still carries
	// MISSING (retention is a host policy; the reference never retires).
	// Bounded to the series capacity, oldest first out (goneQ).
	gone    map[uint64]struct{}
	goneQ   []uint64
	goneCap int
	carried core.Record

	coldStats *coldStats // the cold-path client's counters (metrics only)

	tel *telemetry
}

func newEngine(signal string, t *core.Table, capacity uint64, retainF uint32, replay bool, logger *zap.Logger, clock Clock, tel *telemetry) *engine {
	if clock == nil {
		clock = wallClock{}
	}
	e := &engine{signal: signal, logger: logger, clock: clock, table: t, retainF: retainF, replay: replay, tel: tel}
	e.f = core.NewFilterWithCapacity(t, int(min(capacity, 1<<26)))
	e.goneCap = e.f.Capacity()
	if tel != nil {
		tel.register(e)
	}
	return e
}

// now is the processor's current time: the wall clock, or in replay mode
// the latest arrival attribute seen (0 before any). Called with e.mu held.
func (e *engine) now() int64 {
	if e.replay {
		return e.dataNow
	}
	return e.clock.Now().UnixNano()
}

// arrival is the arrival time of a point or record with attributes m: in
// replay mode its arrival attribute (or, without one, the latest seen, or
// the wall clock before any), otherwise the wall clock time now.
func (e *engine) arrival(m pcommon.Map, now int64) int64 {
	if !e.replay {
		return now
	}
	a, ok := u64Attr(m, attrArrival)
	switch {
	case ok && a <= math.MaxInt64:
		e.dataNow = max(e.dataNow, int64(a))
		return int64(a)
	case e.dataNow != 0:
		return e.dataNow
	}
	return e.clock.Now().UnixNano()
}

// retention for a series' configuration: retainF x stale deadline.
func (e *engine) retention(id uint64, class uint32) int64 {
	if e.retainF == 0 {
		return math.MaxInt64
	}
	c := &e.table.Lookup(id, class).Config
	d := float64(c.ExpectedIntervalNs) * float64(c.StaleFactor) * float64(e.retainF) // config only; not hot-path arithmetic
	if d >= math.MaxInt64 {
		return math.MaxInt64
	}
	return max(int64(d), 1)
}

// expired reports whether a series idle for idle ns with retention retainNs
// is retired by timeout. A series whose Missing record has been reported
// (missing) is retired after its retention; one whose staleness has not fired
// is kept until it does, so that the Missing record is never lost, with a
// backstop at twice the retention for series whose core state was lost (a
// recovered panic) and so never fire.
func expired(idle, retainNs int64, missing bool) bool {
	if idle <= retainNs {
		return false
	}
	return missing || idle-retainNs > retainNs
}

// bury remembers a series retired by timeout while MISSING, so that its
// return carries the flag. Called with e.mu held.
func (e *engine) bury(id uint64) {
	if e.gone == nil {
		e.gone = map[uint64]struct{}{}
	}
	if _, ok := e.gone[id]; ok {
		return
	}
	for len(e.gone) >= max(e.goneCap, 1) && len(e.goneQ) > 0 {
		delete(e.gone, e.goneQ[0])
		e.goneQ = e.goneQ[1:]
	}
	e.gone[id] = struct{}{}
	e.goneQ = append(e.goneQ, id)
}

// carry adds MISSING to the first record of a series that returns after it
// was retired by timeout while MISSING, as the core would have had the
// series been retained (section 6, missing reported before this sample).
// It returns r, or a copy with the flag. Called with e.mu held.
func (e *engine) carry(r *core.Record) *core.Record {
	if len(e.gone) == 0 || r.Kind == core.RecordMissing {
		return r
	}
	if _, ok := e.gone[r.Series]; !ok {
		return r
	}
	delete(e.gone, r.Series)
	if i := indexOf(e.goneQ, r.Series); i >= 0 {
		e.goneQ = append(e.goneQ[:i], e.goneQ[i+1:]...)
	}
	e.carried = *r
	e.carried.Verdict.Flags |= core.FlagMissing
	e.carried.Verdict.Confidence = core.Confidence(e.carried.Verdict.Flags)
	return &e.carried
}

func indexOf(q []uint64, id uint64) int {
	for i, x := range q {
		if x == id {
			return i
		}
	}
	return -1
}

// forget drops a buried series (retired explicitly, by staleness marker:
// the source said it has gone, so its return is a new series).
func (e *engine) forget(id uint64) {
	if _, ok := e.gone[id]; ok {
		delete(e.gone, id)
		if i := indexOf(e.goneQ, id); i >= 0 {
			e.goneQ = append(e.goneQ[:i], e.goneQ[i+1:]...)
		}
	}
}

// recoverFilter replaces a filter whose internal state may be corrupt after a
// panic (ADR 7). Called with e.mu held.
func (e *engine) recoverFilter(r any) {
	e.panics++
	e.logger.Error("plausibility core panicked; passing data UNCHECKED and resetting filter state",
		zap.String("signal", e.signal), zap.Any("panic", r))
	e.f = core.NewFilterWithCapacity(e.table, e.f.Capacity())
}

// observe runs one sample through the core, recovering from panics. It
// returns false if the core panicked.
func (e *engine) observe(s *core.Sample, sink core.Sink) (ok bool) {
	defer func() {
		if r := recover(); r != nil {
			e.recoverFilter(r)
			ok = false
		}
	}()
	if testHookObserve != nil {
		testHookObserve(s)
	}
	e.f.Observe(s, sink)
	return true
}

// guarded runs fn (tick, flush or retire) with panic recovery.
func (e *engine) guarded(fn func()) {
	defer func() {
		if r := recover(); r != nil {
			e.recoverFilter(r)
		}
	}()
	fn()
}

// count tallies a record: its action, the samples it accounts for, and those
// samples under each flag it carries (a Missing record counts as one, as in
// the simulator's scorer).
func (e *engine) count(r *core.Record) {
	c := &e.counts
	c.actions[r.Verdict.Action]++
	n := int64(r.AccountsFor())
	c.samples += n
	if fl := r.Verdict.Flags; fl != 0 {
		w := max(n, 1)
		for b := range c.flagged {
			if fl&(1<<b) != 0 {
				c.flagged[b] += w
			}
		}
	}
}

// flushTelemetry publishes per-batch counters. Called with e.mu held.
func (e *engine) flushTelemetry(ctx context.Context) {
	if e.tel == nil {
		e.counts = recordCounts{}
		return
	}
	e.tel.add(ctx, e.signal, &e.counts, e.panics, e.retired)
	e.counts = recordCounts{}
	e.panics, e.retired = 0, 0
}

// testHookObserve lets tests inject a panic into the core call.
var testHookObserve func(*core.Sample)

// telemetry holds the processor's self-metrics (ADR 7).
type telemetry struct {
	records metric.Int64Counter
	samples metric.Int64Counter
	flagged metric.Int64Counter
	panics  metric.Int64Counter
	retired metric.Int64Counter
	sets    map[string]*signalSets
	mu      sync.Mutex
	engines []*engine
}

func newTelemetry(mp metric.MeterProvider) (*telemetry, error) {
	m := mp.Meter("github.com/adrianco/plausibility/go/processor/plausibilityprocessor")
	t := &telemetry{sets: map[string]*signalSets{}}
	var err error
	if t.records, err = m.Int64Counter("otelcol_processor_plausibility_records",
		metric.WithDescription("Output records by signal and verdict action"), metric.WithUnit("{record}")); err != nil {
		return nil, err
	}
	if t.samples, err = m.Int64Counter("otelcol_processor_plausibility_samples",
		metric.WithDescription("Samples accounted for by output records (1 + suppressed per record)"), metric.WithUnit("{sample}")); err != nil {
		return nil, err
	}
	if t.flagged, err = m.Int64Counter("otelcol_processor_plausibility_flagged_samples",
		metric.WithDescription("Samples accounted for by records carrying each verdict flag (a Missing record counts as one)"),
		metric.WithUnit("{sample}")); err != nil {
		return nil, err
	}
	if t.panics, err = m.Int64Counter("otelcol_processor_plausibility_panics",
		metric.WithDescription("Internal failures recovered by passing data UNCHECKED")); err != nil {
		return nil, err
	}
	if t.retired, err = m.Int64Counter("otelcol_processor_plausibility_retired_series",
		metric.WithDescription("Series retired after the retention period or a staleness marker")); err != nil {
		return nil, err
	}
	series, err := m.Int64ObservableGauge("otelcol_processor_plausibility_series",
		metric.WithDescription("Active series in the hot-path table"))
	if err != nil {
		return nil, err
	}
	overflow, err := m.Int64ObservableGauge("otelcol_processor_plausibility_overflow_series",
		metric.WithDescription("Samples passed UNCHECKED because the series table was full (since the filter was created)"))
	if err != nil {
		return nil, err
	}
	rejected, err := m.Int64ObservableGauge("otelcol_processor_plausibility_rejected_tables",
		metric.WithDescription("Threshold tables rejected as invalid or not newer"))
	if err != nil {
		return nil, err
	}
	coldCalls, err := m.Int64ObservableCounter("otelcol_processor_plausibility_cold_calls",
		metric.WithDescription("Calls to the cold path (cold.endpoint)"))
	if err != nil {
		return nil, err
	}
	coldErrors, err := m.Int64ObservableCounter("otelcol_processor_plausibility_cold_errors",
		metric.WithDescription("Failed calls to the cold path; the hot path continues on its last table"))
	if err != nil {
		return nil, err
	}
	coldTables, err := m.Int64ObservableCounter("otelcol_processor_plausibility_cold_tables",
		metric.WithDescription("Threshold tables from the cold path installed"))
	if err != nil {
		return nil, err
	}
	coldDropped, err := m.Int64ObservableCounter("otelcol_processor_plausibility_cold_dropped_batches",
		metric.WithDescription("Micro-batches dropped because the cold-path ring was full"))
	if err != nil {
		return nil, err
	}
	// RegisterCallback (rather than instrument callbacks) so that the metrics
	// and logs processors, which share instrument names, each report.
	_, err = m.RegisterCallback(func(_ context.Context, o metric.Observer) error {
		t.mu.Lock()
		defer t.mu.Unlock()
		for _, e := range t.engines {
			e.mu.Lock()
			st := e.f.Stats()
			e.mu.Unlock()
			sig := metric.WithAttributes(attribute.String("signal", e.signal))
			o.ObserveInt64(series, int64(st.SeriesCount), sig)
			o.ObserveInt64(overflow, int64(st.OverflowSeries), sig)
			o.ObserveInt64(rejected, int64(st.RejectedTables), sig)
			if c := e.coldStats; c != nil {
				o.ObserveInt64(coldCalls, c.calls.Load(), sig)
				o.ObserveInt64(coldErrors, c.errors.Load(), sig)
				o.ObserveInt64(coldTables, c.tables.Load(), sig)
				o.ObserveInt64(coldDropped, c.dropped.Load(), sig)
			}
		}
		return nil
	}, series, overflow, rejected, coldCalls, coldErrors, coldTables, coldDropped)
	if err != nil {
		return nil, err
	}
	return t, nil
}

func (t *telemetry) register(e *engine) {
	t.mu.Lock()
	t.engines = append(t.engines, e)
	sets := &signalSets{signal: attribute.NewSet(attribute.String("signal", e.signal))}
	for a := range sets.actions {
		sets.actions[a] = attribute.NewSet(attribute.String("signal", e.signal), attribute.String("action", core.Action(a).String()))
	}
	for b, name := range core.FlagNames {
		sets.flags[b] = attribute.NewSet(attribute.String("signal", e.signal), attribute.String("flag", name))
	}
	t.sets[e.signal] = sets
	t.mu.Unlock()
}

// signalSets are the precomputed attribute sets of one signal.
type signalSets struct {
	signal  attribute.Set
	actions [6]attribute.Set
	flags   [len(core.FlagNames)]attribute.Set
}

func (t *telemetry) add(ctx context.Context, signal string, c *recordCounts, panics, retired int64) {
	sets := t.sets[signal]
	for a, n := range c.actions {
		if n > 0 {
			t.records.Add(ctx, n, metric.WithAttributeSet(sets.actions[a]))
		}
	}
	if c.samples > 0 {
		t.samples.Add(ctx, c.samples, metric.WithAttributeSet(sets.signal))
	}
	for b, n := range c.flagged {
		if n > 0 {
			t.flagged.Add(ctx, n, metric.WithAttributeSet(sets.flags[b]))
		}
	}
	sig := metric.WithAttributes(attribute.String("signal", signal))
	if panics > 0 {
		t.panics.Add(ctx, panics, sig)
	}
	if retired > 0 {
		t.retired.Add(ctx, retired, sig)
	}
}

// ticker runs fn every interval until stop is closed.
func runTicker(interval time.Duration, stop <-chan struct{}, wg *sync.WaitGroup, fn func()) {
	wg.Add(1)
	go func() {
		defer wg.Done()
		t := time.NewTicker(interval)
		defer t.Stop()
		for {
			select {
			case <-stop:
				return
			case <-t.C:
				fn()
			}
		}
	}()
}

func errf(format string, a ...any) error { return fmt.Errorf("plausibility: "+format, a...) }
