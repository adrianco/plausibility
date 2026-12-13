package core

import (
	"errors"
	"fmt"
	"math"
	"slices"
	"sync/atomic"
)

const u32Max = math.MaxUint32

type pendingKind uint8

const (
	pendingNone pendingKind = iota
	pendingRun
	pendingSummary
)

type runAcc struct {
	value   float64
	count   uint64
	firstNs int64
	lastNs  int64
	flags   uint16
	lagMs   uint32
	rung    Rung
}

type summaryAcc struct {
	count   uint64
	sum     float64
	min     float64
	max     float64
	last    float64
	firstNs int64
	lastNs  int64
	flags   uint16
	lagMs   uint32
	rung    Rung
	sketch  Sketch
}

// series is the per-series state of section 3. Hot fields first.
type series struct {
	id             uint64
	count          uint64
	lastEventNs    int64
	lastArrivalNs  int64
	lastSeq        uint64
	lastStartNs    int64
	lastValue      float64
	intervalEwmaNs int64
	lagEwmaNs      int64
	deadlineNs     int64
	sched          int64 // live key of this series' timer entry, if armed
	windowStartNs  int64
	windowCount    uint32
	prevWindowCnt  uint32
	sampleCounter  uint32
	heldSuppressed uint32
	hasValue       bool
	missingRep     bool
	armed          bool
	live           bool
	rung           Rung
	pending        pendingKind
	heldFlags      uint16
	heldLagMs      uint32
	summary        uint32 // index into the summary pool when pending == pendingSummary
	class          uint32 // class of the most recent sample (for records not tied to a sample)
	heldValue      float64
	heldFirstNs    int64
	heldLastNs     int64
	run            runAcc
}

// Stats are the filter counters.
type Stats struct {
	NowNs               int64
	SeriesCount         int
	OverflowSeries      uint64
	GlobalWindowStartNs int64
	GlobalWindowCount   uint32
	ArmedTimers         int
	RejectedTables      uint64
}

// ErrStaleVersion is returned by Publish for a table whose version is not
// greater than the current one.
var ErrStaleVersion = errors.New("threshold table version not greater than current")

// Filter is the single-threaded hot-path filter. It is not safe for
// concurrent use; hosts shard series across filters or serialise calls.
// Threshold tables are swapped with Publish, or from a SharedTable with Sync.
type Filter struct {
	table          *Table
	seen           *Table
	rejectedTables uint64

	now      int64
	capacity int
	index    []indexSlot
	mask     uint64
	series   []series
	free     []uint32 // retired series slots
	sums     []summaryAcc
	freeSums []uint32
	timers   timerHeap
	overflow uint64
	gwStart  int64
	gwCount  uint32
	gwOn     bool
	scratch  []uint64
	rec      Record
	keyed    Sample // the sample re-keyed to its cluster representative (revision 7)
}

type indexSlot struct {
	id  uint64
	idx uint32 // state index + 1, 0 = empty
}

// NewFilter returns a filter with capacity for table.MaxSeries() series
// (clamped to 1<<26; use NewFilterWithCapacity to choose).
func NewFilter(t *Table) *Filter {
	c := t.MaxSeries()
	if c > 1<<26 {
		c = 1 << 26
	}
	return NewFilterWithCapacity(t, int(c))
}

// NewFilterWithCapacity returns a filter whose series table holds capacity
// series. The effective cap is min(capacity, MaxSeries of the table in force).
func NewFilterWithCapacity(t *Table, capacity int) *Filter {
	if capacity < 1 {
		capacity = 1
	}
	if capacity > u32Max-1 {
		capacity = u32Max - 1
	}
	slots := 2
	for slots < 2*capacity {
		slots <<= 1
	}
	return &Filter{
		table:    t,
		seen:     t,
		now:      math.MinInt64,
		capacity: capacity,
		index:    make([]indexSlot, slots),
		mask:     uint64(slots - 1),
		series:   make([]series, 0, capacity),
		free:     make([]uint32, 0, min(capacity, 1<<16)),
		timers:   newTimerHeap(capacity),
	}
}

// Table returns the threshold table in force.
func (f *Filter) Table() *Table { return f.table }

// Capacity is the series capacity fixed at construction.
func (f *Filter) Capacity() int { return f.capacity }

// Publish swaps the threshold table. A table whose version is not greater
// than the current one is rejected and counted; state is kept.
func (f *Filter) Publish(t *Table) error {
	if t.Version() <= f.table.Version() {
		f.rejectedTables++
		return fmt.Errorf("%w: current %d, offered %d", ErrStaleVersion, f.table.Version(), t.Version())
	}
	f.table = t
	return nil
}

// PublishSpec validates and publishes a table; an invalid table is rejected
// and counted like a stale one (section 2.3).
func (f *Filter) PublishSpec(spec TableSpec) error {
	t, err := NewTable(spec)
	if err != nil {
		f.rejectedTables++
		return err
	}
	return f.Publish(t)
}

// SharedTable is a threshold table slot shared between a publisher (the cold
// path) and filters on other goroutines (ADR 8). Old tables are reclaimed by
// the garbage collector.
type SharedTable struct{ p atomic.Pointer[Table] }

// NewSharedTable returns a slot holding t.
func NewSharedTable(t *Table) *SharedTable {
	s := &SharedTable{}
	s.p.Store(t)
	return s
}

// Load returns the current table.
func (s *SharedTable) Load() *Table { return s.p.Load() }

// Store publishes t.
func (s *SharedTable) Store(t *Table) { s.p.Store(t) }

// Sync adopts the shared table if it changed (one atomic load when
// unchanged). It returns true if a new table was accepted.
func (f *Filter) Sync(s *SharedTable) bool {
	t := s.p.Load()
	if t == f.seen {
		return false
	}
	f.seen = t
	return f.Publish(t) == nil
}

// Stats returns the filter counters.
func (f *Filter) Stats() Stats {
	return Stats{
		NowNs:               f.now,
		SeriesCount:         len(f.series) - len(f.free),
		OverflowSeries:      f.overflow,
		GlobalWindowStartNs: f.gwStart,
		GlobalWindowCount:   f.gwCount,
		ArmedTimers:         len(f.timers.heap),
		RejectedTables:      f.rejectedTables,
	}
}

func (f *Filter) verdict(e *SeriesEntry, fl uint16, a Action, suppressed, lag uint32, rung Rung) Verdict {
	fl |= f.table.coldBits(e, f.now)
	return Verdict{Confidence: Confidence(fl), Action: a, Flags: fl, Suppressed: suppressed, LagMs: lag,
		FormatVersion: FormatVersion, Rung: rung, ThresholdVersion: f.table.version}
}

func suppressedOf(count uint64) uint32 {
	if count == 0 {
		return 0
	}
	if count-1 > u32Max {
		return u32Max
	}
	return uint32(count - 1)
}

// lookupIdx returns the state index of series id and the probe slot where it
// would be inserted.
func (f *Filter) lookupIdx(id uint64) (int, uint64) {
	h := mix(id) & f.mask
	for {
		s := &f.index[h]
		if s.idx == 0 {
			return -1, h
		}
		if s.id == id {
			return int(s.idx - 1), h
		}
		h = (h + 1) & f.mask
	}
}

func (f *Filter) setRung(sr *series, r Rung) {
	if r == RungSample && sr.rung != RungSample {
		sr.sampleCounter = 0
	}
	sr.rung = r
}

// Observe processes one sample (section 5), emitting records to out. A
// sample of a series the table maps to a template cluster is processed, and
// its records keyed, as the cluster's representative (section 2.2b).
func (f *Filter) Observe(s *Sample, out Sink) {
	t := f.table
	if s.ArrivalNs > f.now {
		f.now = s.ArrivalNs
	}
	now := f.now
	f.fireStale(out)
	// Step 1a (revision 7, section 2.2b): the sample is processed as its
	// effective series, the representative of its template cluster. State its
	// own id still holds (from before it joined the cluster, or from when it
	// was the representative) is retired first, exactly as Retire.
	if e := t.Rep(s.Series); e != s.Series {
		f.Retire(s.Series, out)
		f.keyed = *s
		f.keyed.Series = e
		s = &f.keyed
	}
	arrival := now
	lag := satSub(arrival, s.EventNs)
	lms := lagMs(lag)

	entry := t.Lookup(s.Series, s.Class)
	cfg := &entry.Config
	i, slot := f.lookupIdx(s.Series)
	if i < 0 {
		n := len(f.series) - len(f.free)
		limit := uint64(f.capacity)
		if t.maxSeries < limit {
			limit = t.maxSeries
		}
		if uint64(n) >= limit {
			f.overflow++
			r := &f.rec
			r.Kind = RecordSample
			r.Series = s.Series
			r.Sample = *s
			r.Sketch = nil
			r.Verdict = Verdict{Confidence: Confidence(FlagUnchecked), Action: ActionPass, Flags: FlagUnchecked,
				LagMs: lms, FormatVersion: FormatVersion, Rung: RungPass, ThresholdVersion: t.version}
			out.Emit(r)
			return
		}
		st := series{
			id:             s.Series,
			live:           true,
			lastEventNs:    math.MinInt64,
			lastArrivalNs:  arrival,
			lastValue:      math.NaN(),
			intervalEwmaNs: cfg.ExpectedIntervalNs,
			deadlineNs:     satAdd(arrival, satMulU32(cfg.ExpectedIntervalNs, cfg.StaleFactor)),
			windowStartNs:  floorTo(arrival, cfg.WindowNs),
			heldValue:      math.NaN(),
		}
		if k := len(f.free); k > 0 {
			i = int(f.free[k-1])
			f.free = f.free[:k-1]
			f.series[i] = st
		} else {
			i = len(f.series)
			f.series = append(f.series, st)
		}
		f.index[slot] = indexSlot{id: s.Series, idx: uint32(i + 1)}
	}
	sr := &f.series[i]
	sr.class = s.Class

	// Section 7.1: window roll, before checks.
	w := cfg.WindowNs
	ws := sr.windowStartNs
	if arrival >= satAdd(ws, w) {
		newStart := floorTo(arrival, w)
		if newStart == satAdd(ws, w) {
			sr.prevWindowCnt = sr.windowCount
		} else {
			sr.prevWindowCnt = 0
		}
		sr.windowCount = 0
		sr.windowStartNs = newStart
		f.flushPending(sr, entry, out)
		old := sr.rung
		r := target(sr.prevWindowCnt, cfg.Budget)
		if d := old.down(); d > r {
			r = d
		}
		f.setRung(sr, r)
		if old == RungSample && r != RungSample {
			f.flushHeld(sr, entry, out)
		}
	}
	gw := t.def.Config.WindowNs
	if !f.gwOn || arrival >= satAdd(f.gwStart, gw) {
		f.gwOn = true
		f.gwStart = floorTo(arrival, gw)
		f.gwCount = 0
	}
	f.gwCount = satIncU32(f.gwCount)
	sr.windowCount = satIncU32(sr.windowCount)
	wc := sr.windowCount
	// Section 7.2: escalation within a window.
	if tg := target(wc, cfg.Budget); tg > sr.rung {
		f.flushPending(sr, entry, out)
		f.setRung(sr, tg)
	}

	// Step 3: flags against the state before this sample.
	v := s.Value
	vbits := math.Float64bits(v)
	vnan := v != v
	missingBefore := sr.missingRep
	countBefore := sr.count
	warm := countBefore >= uint64(cfg.Warmup)
	future := s.EventNs > satAdd(arrival, cfg.FutureToleranceNs)
	var fl uint16
	if missingBefore {
		fl |= FlagMissing
	}
	// 6.1a counter epochs (revision 6).
	epochChange := s.StartNs != 0 && sr.lastStartNs != 0 && s.StartNs > sr.lastStartNs
	oldEpoch := s.StartNs != 0 && sr.lastStartNs != 0 && s.StartNs < sr.lastStartNs
	ooo := (s.Seq != 0 && sr.lastSeq != 0 && s.Seq <= sr.lastSeq && !epochChange) ||
		oldEpoch ||
		s.EventNs < sr.lastEventNs ||
		(s.EventNs == sr.lastEventNs && sr.hasValue && vbits == math.Float64bits(sr.lastValue))
	if ooo {
		fl |= FlagOutOfOrder
	}
	if v > cfg.Max ||
		(math.IsInf(v, 1) && !math.IsInf(cfg.Max, 0)) ||
		(math.IsInf(v, -1) && !math.IsInf(cfg.Min, 0)) ||
		(cfg.Kind == KindCounter && ((sr.hasValue && v < sr.lastValue && !ooo && !epochChange) || v < 0)) {
		fl |= FlagOverflow
	}
	if vnan ||
		(v < cfg.Min && cfg.Kind != KindCounter && !math.IsInf(v, 0)) ||
		(cfg.Kind == KindGauge && sr.hasValue && isFinite(sr.lastValue) && isFinite(v) &&
			absBits(float64(v-sr.lastValue)) > cfg.MaxStep) ||
		future {
		fl |= FlagCorrupt
	}
	if wc > cfg.Budget || f.gwCount > t.globalBudget {
		fl |= FlagTooRapid
	}
	lagLimit := satMulU32(sr.lagEwmaNs, cfg.LagFactor)
	if cfg.LagFloorNs > lagLimit {
		lagLimit = cfg.LagFloorNs
	}
	if warm && lag > lagLimit {
		fl |= FlagDelayed
	}

	// Step 4: state update (6.8).
	if countBefore > 0 && !missingBefore {
		sr.intervalEwmaNs = ewma3(sr.intervalEwmaNs, satSub(arrival, sr.lastArrivalNs))
	}
	if fl&FlagDelayed == 0 {
		l := lag
		if l < 0 {
			l = 0
		}
		sr.lagEwmaNs = ewma3(sr.lagEwmaNs, l)
	}
	if !ooo {
		if !future {
			sr.lastEventNs = s.EventNs
		}
		if s.Seq != 0 || epochChange {
			sr.lastSeq = s.Seq
		}
		if s.StartNs != 0 {
			sr.lastStartNs = s.StartNs
		}
		if !vnan {
			sr.lastValue = v
			sr.hasValue = true
		}
	}
	sr.lastArrivalNs = arrival
	if countBefore != math.MaxUint64 {
		sr.count = countBefore + 1
	}
	deadline := satAdd(arrival, satMulU32(cfg.ExpectedIntervalNs, cfg.StaleFactor))
	sr.deadlineNs = deadline
	sr.missingRep = false
	if warm && sr.intervalEwmaNs > satMulU32(cfg.ExpectedIntervalNs, cfg.InfrequentFactor) {
		fl |= FlagInfrequent
	}

	// Staleness timer: arm, or move earlier; later deadlines apply lazily.
	if !sr.armed || deadline < sr.sched {
		sr.armed = true
		sr.sched = deadline
		if len(f.timers.heap) == cap(f.timers.heap) {
			f.compactTimers()
		}
		f.timers.push(uint32(i), sr.id, deadline)
	}

	// Step 5: spike ladder (7.3).
	switch sr.rung {
	case RungPass:
		held, hf := sr.heldSuppressed, sr.heldFlags
		sr.heldSuppressed, sr.heldFlags = 0, 0
		vf := fl | hf | t.coldBits(entry, now)
		a := ActionPass
		if vf&FlagHazards != 0 {
			a = ActionAnnotate
		}
		f.emitSample(s, f.verdict(entry, vf, a, held, lms, RungPass), out)
	case RungDedup:
		if sr.pending == pendingRun && math.Float64bits(sr.run.value) == vbits && sr.run.count < u32Max {
			sr.run.count++
			sr.run.lastNs = arrival
			sr.run.flags |= fl
			sr.run.lagMs = lms
		} else {
			f.flushPending(sr, entry, out)
			sr.pending = pendingRun
			sr.run = runAcc{value: v, count: 1, firstNs: arrival, lastNs: arrival, flags: fl, lagMs: lms, rung: sr.rung}
		}
	case RungSummarise:
		if sr.pending != pendingSummary || f.sums[sr.summary].count >= u32Max {
			f.flushPending(sr, entry, out)
			var k uint32
			if n := len(f.freeSums); n > 0 {
				k = f.freeSums[n-1]
				f.freeSums = f.freeSums[:n-1]
			} else {
				f.sums = append(f.sums, summaryAcc{})
				k = uint32(len(f.sums) - 1)
			}
			a := &f.sums[k]
			a.count, a.sum = 0, 0
			a.min, a.max, a.last = math.NaN(), math.NaN(), math.NaN()
			a.firstNs, a.lastNs = arrival, arrival
			a.flags, a.lagMs, a.rung = 0, 0, sr.rung
			a.sketch.Reset()
			sr.pending = pendingSummary
			sr.summary = k
		}
		a := &f.sums[sr.summary]
		a.count++
		if !vnan {
			a.sum = float64(a.sum + v)
			if a.min != a.min || v < a.min {
				a.min = v
			}
			if a.max != a.max || v > a.max {
				a.max = v
			}
		}
		a.last = v
		a.lastNs = arrival
		a.sketch.Insert(v)
		a.flags |= fl
		a.lagMs = lms
	case RungSample:
		sr.sampleCounter++ // wraps modulo 2^32 (revision 5)
		keep := cfg.SampleKeep
		if keep == 1 || sr.sampleCounter%keep == 1 {
			held, hf := sr.heldSuppressed, sr.heldFlags
			sr.heldSuppressed, sr.heldFlags = 0, 0
			f.emitSample(s, f.verdict(entry, fl|hf, ActionSample, held, lms, RungSample), out)
		} else {
			if sr.heldSuppressed == u32Max {
				f.flushHeld(sr, entry, out)
			}
			if sr.heldSuppressed == 0 {
				sr.heldFirstNs = arrival
			}
			sr.heldSuppressed++
			sr.heldFlags |= fl
			sr.heldValue = v
			sr.heldLastNs = arrival
			sr.heldLagMs = lms
		}
	}
}

func isFinite(v float64) bool { return !math.IsNaN(v) && !math.IsInf(v, 0) }

func (f *Filter) emitSample(s *Sample, v Verdict, out Sink) {
	r := &f.rec
	r.Kind = RecordSample
	r.Series = s.Series
	r.Sample = *s
	r.Sketch = nil
	r.Verdict = v
	out.Emit(r)
}

// flushPending emits and clears the pending run or summary (section 7.5).
func (f *Filter) flushPending(sr *series, e *SeriesEntry, out Sink) {
	switch sr.pending {
	case pendingRun:
		sr.pending = pendingNone
		ru := &sr.run
		r := &f.rec
		r.Kind = RecordRun
		r.Series = sr.id
		r.Value = ru.value
		r.Count = ru.count
		r.FirstNs = ru.firstNs
		r.LastNs = ru.lastNs
		r.Sketch = nil
		a := ActionDedup
		if ru.rung == RungSample {
			a = ActionSample
		}
		r.Verdict = f.verdict(e, ru.flags|FlagSummarised, a, suppressedOf(ru.count), ru.lagMs, ru.rung)
		out.Emit(r)
	case pendingSummary:
		sr.pending = pendingNone
		k := sr.summary
		a := &f.sums[k]
		r := &f.rec
		r.Kind = RecordSummary
		r.Series = sr.id
		r.Count = a.count
		r.Sum = a.sum
		r.Min = a.min
		r.Max = a.max
		r.Last = a.last
		r.FirstNs = a.firstNs
		r.LastNs = a.lastNs
		r.Sketch = &a.sketch
		r.Verdict = f.verdict(e, a.flags|FlagSummarised, ActionSummarise, suppressedOf(a.count), a.lagMs, a.rung)
		out.Emit(r)
		r.Sketch = nil
		f.freeSums = append(f.freeSums, k)
	}
}

// flushHeld emits the held run if held_suppressed > 0 (section 4).
func (f *Filter) flushHeld(sr *series, e *SeriesEntry, out Sink) {
	n := sr.heldSuppressed
	if n == 0 {
		return
	}
	hf := sr.heldFlags
	sr.heldSuppressed, sr.heldFlags = 0, 0
	r := &f.rec
	r.Kind = RecordRun
	r.Series = sr.id
	r.Value = sr.heldValue
	r.Count = uint64(n)
	r.FirstNs = sr.heldFirstNs
	r.LastNs = sr.heldLastNs
	r.Sketch = nil
	r.Verdict = f.verdict(e, hf|FlagSummarised, ActionSample, n-1, sr.heldLagMs, RungSample)
	out.Emit(r)
}

// compactTimers drops superseded entries from the timer heap (those of
// retired series, of disarmed series, and keys replaced by an earlier
// deadline) and restores the heap order. Entries are lazy (timer.go), so
// without this, retiring or re-arming series faster than their old entries
// surface grows the heap without bound. Each series has at most one live
// entry, and the heap holds twice the series capacity, so a compaction
// at full frees at least half of it: amortized O(1) per push, and no
// allocation. Firing order is unchanged: it depends only on the live keys.
func (f *Filter) compactTimers() {
	h := f.timers.heap
	n := 0
	for _, e := range h {
		sr := &f.series[e.idx]
		if sr.armed && sr.id == e.series && sr.sched == e.deadline {
			h[n] = e
			n++
		}
	}
	f.timers.heap = h[:n]
	f.timers.heapify()
}

// fireStale fires staleness for every armed series with deadline <= now in
// ascending (deadline, series) order: pending record, held run, Missing.
func (f *Filter) fireStale(out Sink) {
	now := f.now
	for len(f.timers.heap) > 0 {
		top := f.timers.heap[0]
		if top.deadline > now {
			return
		}
		sr := &f.series[top.idx]
		if !sr.armed || top.series != sr.id || top.deadline != sr.sched {
			f.timers.pop() // superseded entry
			continue
		}
		d := sr.deadlineNs
		if d != top.deadline {
			// Lazily scheduled: the true deadline is later. Re-key and retry.
			sr.sched = d
			f.timers.rekeyTop(d)
			continue
		}
		f.timers.pop()
		sr.armed = false
		e := f.table.Lookup(top.series, sr.class)
		f.flushPending(sr, e, out)
		f.flushHeld(sr, e, out)
		sr.missingRep = true
		r := &f.rec
		r.Kind = RecordMissing
		r.Series = sr.id
		r.DeadlineNs = d
		r.Sketch = nil
		r.Verdict = f.verdict(e, FlagMissing, ActionMissing, 0, 0, sr.rung)
		out.Emit(r)
	}
}

// Tick advances time without a sample and fires staleness (section 2.2).
func (f *Filter) Tick(nowNs int64, out Sink) {
	if nowNs > f.now {
		f.now = nowNs
	}
	f.fireStale(out)
}

// Flush emits all pending runs, summaries and held runs in ascending series
// order (section 7.5).
func (f *Filter) Flush(out Sink) {
	ids := f.scratch[:0]
	for i := range f.series {
		sr := &f.series[i]
		if sr.live && (sr.pending != pendingNone || sr.heldSuppressed > 0) {
			ids = append(ids, sr.id)
		}
	}
	slices.Sort(ids)
	for _, id := range ids {
		i, _ := f.lookupIdx(id)
		sr := &f.series[i]
		e := f.table.Lookup(id, sr.class)
		f.flushPending(sr, e, out)
		f.flushHeld(sr, e, out)
	}
	f.scratch = ids
}

// Retire ends a series the host knows has gone (section 2.2a, revision 6):
// it flushes the pending record and held run, then deletes the series' state
// and staleness entry, freeing its slot. No Missing record is emitted.
// Retiring an unknown series does nothing. It reports whether the series existed.
func (f *Filter) Retire(id uint64, out Sink) bool {
	i, h := f.lookupIdx(id)
	if i < 0 {
		return false
	}
	sr := &f.series[i]
	e := f.table.Lookup(id, sr.class)
	f.flushPending(sr, e, out)
	f.flushHeld(sr, e, out)
	*sr = series{} // not live, not armed: its heap entry is discarded when it surfaces
	f.free = append(f.free, uint32(i))
	f.indexDelete(h)
	return true
}

// indexDelete removes slot h from the linear-probing index by backward shift.
func (f *Filter) indexDelete(h uint64) {
	m := f.mask
	i := h
	j := h
	for {
		j = (j + 1) & m
		if f.index[j].idx == 0 {
			break
		}
		k := mix(f.index[j].id) & m // home slot of the entry at j
		// The entry stays if its home lies cyclically in (i, j].
		if (i <= j && i < k && k <= j) || (i > j && (i < k || k <= j)) {
			continue
		}
		f.index[i] = f.index[j]
		i = j
	}
	f.index[i] = indexSlot{}
}
