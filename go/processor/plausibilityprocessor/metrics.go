package plausibilityprocessor

import (
	"cmp"
	"context"
	"math"
	"slices"
	"sync"

	"go.opentelemetry.io/collector/component"
	"go.opentelemetry.io/collector/consumer"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/pmetric"
	"go.uber.org/zap"

	"github.com/adrianco/plausibility/go/core"
)

// metricMeta is what the processor remembers about a series so that records
// not tied to an incoming data point (runs, summaries, held runs, Missing)
// can be emitted as OTLP. It is cold-path state (allocated once per series).
type metricMeta struct {
	name, desc, unit string
	typ              pmetric.MetricType
	temporality      pmetric.AggregationTemporality
	monotonic        bool
	attrs            pcommon.Map // data point attributes
	res              pcommon.Map // resource attributes
	resKey           uint64
	scopeName        string
	scopeVersion     string
	class            uint32
	lastStart        int64
	lastSeen         int64
	retainNs         int64
	missing          bool // Missing reported and the series has not returned

	// Identity of the in-place points, for staleness markers (stale.go);
	// captured once at creation when Config.StaleMarkers is on.
	scopeSchemaURL string
	scopeAttrs     pcommon.Map
	scopeKey       uint64
	passAttrs      pcommon.Map // point attributes as exported, minus verdict attributes
	stale          staleSet    // verdict combinations recently exported in place
}

type metricsProcessor struct {
	cfg    *Config
	eng    *engine
	next   consumer.Metrics
	logger *zap.Logger

	meta  map[uint64]*metricMeta
	h     hasher
	pts   []pointRef
	order []int32
	va    verdictAttrs

	// Per-call state, valid with eng.mu held.
	cur     pmetric.NumberDataPoint
	curID   uint64
	curMeta *metricMeta
	matched bool
	inObs   bool
	out     *outMetrics

	cold *coldClient // nil without cold.endpoint

	stop chan struct{}
	wg   sync.WaitGroup
}

func newMetricsProcessor(cfg *Config, logger *zap.Logger, clock Clock, tel *telemetry, next consumer.Metrics) (*metricsProcessor, error) {
	cfg.compile()
	t, err := cfg.metricsTable()
	if err != nil {
		return nil, err
	}
	va, err := verdictMask(cfg.VerdictAttributes)
	if err != nil {
		return nil, err
	}
	p := &metricsProcessor{
		va:     verdictAttrs(va),
		cfg:    cfg,
		eng:    newEngine("metrics", t, cfg.MaxSeries, cfg.RetentionFactor, cfg.UseArrivalAttribute, logger, clock, tel),
		next:   next,
		logger: logger,
		meta:   map[uint64]*metricMeta{},
	}
	if cfg.Cold.Endpoint != "" {
		spec, err := cfg.metricsSpec()
		if err != nil {
			return nil, err
		}
		if p.cold, err = newColdClient("metrics", cfg.Cold, p.eng, spec, logger); err != nil {
			return nil, err
		}
		p.eng.coldStats = &p.cold.stats
	}
	if onNewMetrics != nil {
		onNewMetrics(p)
	}
	return p, nil
}

// onNewMetrics is a test hook.
var onNewMetrics func(*metricsProcessor)

// Emit receives core records (core.Sink).
func (p *metricsProcessor) Emit(r *core.Record) {
	r = p.eng.carry(r)
	p.eng.count(r)
	if p.cold != nil {
		p.cold.record(r)
	}
	if p.inObs && r.Kind == core.RecordSample && r.Series == p.curID && !p.matched {
		p.matched = true
		p.curMeta.missing = false
		p.va.put(p.cur.Attributes(), &r.Verdict)
		if p.cfg.StaleMarkers {
			p.curMeta.stale.add(p.va.key(&r.Verdict))
		}
		return
	}
	m := p.meta[r.Series]
	if m == nil {
		return // cannot happen: metadata lives as long as the series
	}
	m.missing = r.Kind == core.RecordMissing
	p.out.record(m, r)
}

// kindOf infers the hot-path kind from the OTLP metric type.
func kindOf(m pmetric.Metric) core.Kind {
	if m.Type() == pmetric.MetricTypeSum {
		s := m.Sum()
		if s.AggregationTemporality() == pmetric.AggregationTemporalityDelta {
			return core.KindDelta
		}
		if s.IsMonotonic() {
			return core.KindCounter
		}
	}
	return core.KindGauge
}

func attrMatch(want map[string]string, maps ...pcommon.Map) bool {
	for k, v := range want {
		found := false
		for _, m := range maps {
			if x, ok := m.Get(k); ok && x.AsString() == v {
				found = true
				break
			}
		}
		if !found {
			return false
		}
	}
	return true
}

func (p *metricsProcessor) classify(name string, k core.Kind, attrs, res pcommon.Map) uint32 {
	for i := range p.cfg.Metrics {
		r := &p.cfg.Metrics[i]
		if r.Name != "" && r.Name != name {
			continue
		}
		if r.re != nil && !r.re.MatchString(name) {
			continue
		}
		if !attrMatch(r.Attributes, attrs, res) {
			continue
		}
		return classOf(i+1, k)
	}
	return classOf(0, k)
}

func (p *metricsProcessor) newMeta(id uint64, m pmetric.Metric, dp pmetric.NumberDataPoint, res pcommon.Map, resKey uint64, scope pcommon.InstrumentationScope, schemaURL string, now int64) *metricMeta {
	mm := &metricMeta{
		name: m.Name(), desc: m.Description(), unit: m.Unit(), typ: m.Type(),
		attrs: pcommon.NewMap(), res: pcommon.NewMap(), resKey: resKey,
		scopeName: scope.Name(), scopeVersion: scope.Version(),
	}
	if m.Type() == pmetric.MetricTypeSum {
		mm.temporality = m.Sum().AggregationTemporality()
		mm.monotonic = m.Sum().IsMonotonic()
	}
	dp.Attributes().CopyTo(mm.attrs)
	mm.attrs.RemoveIf(func(k string, _ pcommon.Value) bool { return !identifying(k) })
	res.CopyTo(mm.res)
	if p.cfg.StaleMarkers {
		p.captureStale(mm, dp, scope, schemaURL)
	}
	if c, ok := u64Attr(dp.Attributes(), attrClass); ok && c <= math.MaxUint32 {
		mm.class = uint32(c) // explicit class from the source (e.g. the simulator)
	} else {
		mm.class = p.classify(mm.name, kindOf(m), mm.attrs, res)
	}
	mm.retainNs = p.eng.retention(id, mm.class)
	mm.lastSeen = now
	if p.cold != nil {
		p.cold.class(id, mm.class)
	}
	return mm
}

func numberValue(dp pmetric.NumberDataPoint) float64 {
	if dp.ValueType() == pmetric.NumberDataPointValueTypeInt {
		return float64(dp.IntValue())
	}
	return dp.DoubleValue()
}

// processMetrics judges every gauge and sum data point, annotates the ones
// that pass or are kept, removes the ones folded into runs, summaries or held
// runs, and appends synthesized points for records not tied to an input.
func (p *metricsProcessor) processMetrics(ctx context.Context, md pmetric.Metrics) (pmetric.Metrics, error) {
	e := p.eng
	e.mu.Lock()
	defer e.mu.Unlock()
	now := e.clock.Now().UnixNano()
	p.out = newOutMetrics(p.va, p.cfg.StaleMarkers)
	// Pass 1: collect judgeable points in traversal order.
	pts := p.pts[:0]
	rms := md.ResourceMetrics()
	for i := 0; i < rms.Len(); i++ {
		rm := rms.At(i)
		res := rm.Resource().Attributes()
		resKey := SeriesID("", res)
		sms := rm.ScopeMetrics()
		for j := 0; j < sms.Len(); j++ {
			sm := sms.At(j)
			ms := sm.Metrics()
			for k := 0; k < ms.Len(); k++ {
				m := ms.At(k)
				dps, ok := numberPoints(m)
				if !ok {
					continue // histograms and summaries pass through unjudged
				}
				for d := 0; d < dps.Len(); d++ {
					dp := dps.At(d)
					pts = append(pts, pointRef{m: m, dp: dp, res: res, resKey: resKey, scope: sm.Scope(), schemaURL: sm.SchemaUrl(), arrival: e.arrival(dp.Attributes(), now)})
				}
			}
		}
	}
	// Pass 2: observe. Arrival times must be non-decreasing (section 2.1);
	// with arrival attributes (replay), points are taken in arrival order,
	// since OTLP groups a batch by resource and metric, not by arrival.
	order := p.order[:0]
	for i := range pts {
		order = append(order, int32(i))
	}
	if p.cfg.UseArrivalAttribute {
		slices.SortStableFunc(order, func(a, b int32) int { return cmp.Compare(pts[a].arrival, pts[b].arrival) })
	}
	for _, i := range order {
		r := &pts[i]
		r.keep = p.processPoint(r.m, r.dp, r.res, r.resKey, r.scope, r.schemaURL, r.arrival)
	}
	// Pass 3: remove folded points, in traversal order.
	n := 0
	for i := 0; i < rms.Len(); i++ {
		sms := rms.At(i).ScopeMetrics()
		for j := 0; j < sms.Len(); j++ {
			ms := sms.At(j).Metrics()
			for k := 0; k < ms.Len(); k++ {
				dps, ok := numberPoints(ms.At(k))
				if !ok {
					continue
				}
				dps.RemoveIf(func(pmetric.NumberDataPoint) bool { n++; return !pts[n-1].keep })
			}
		}
	}
	clear(pts) // drop references to pdata
	p.pts, p.order = pts[:0], order[:0]
	p.sweep(e.now())
	p.out.moveTo(md)
	p.out = nil
	p.drainGauges(md)
	e.flushTelemetry(ctx)
	return md, nil
}

type pointRef struct {
	m         pmetric.Metric
	dp        pmetric.NumberDataPoint
	res       pcommon.Map
	resKey    uint64
	scope     pcommon.InstrumentationScope
	schemaURL string
	arrival   int64
	keep      bool
}

func numberPoints(m pmetric.Metric) (pmetric.NumberDataPointSlice, bool) {
	switch m.Type() {
	case pmetric.MetricTypeGauge:
		return m.Gauge().DataPoints(), true
	case pmetric.MetricTypeSum:
		return m.Sum().DataPoints(), true
	}
	return pmetric.NumberDataPointSlice{}, false
}

// processPoint observes one data point and reports whether it stays in the
// output (annotated) or was folded into an aggregate record.
func (p *metricsProcessor) processPoint(m pmetric.Metric, dp pmetric.NumberDataPoint, res pcommon.Map, resKey uint64, scope pcommon.InstrumentationScope, schemaURL string, arrival int64) bool {
	attrs := dp.Attributes()
	id, ok := u64Attr(attrs, attrSeriesID)
	if !ok {
		p.h.add(attrs)
		p.h.add(res)
		id = p.h.sum(m.Name())
	}
	mm := p.meta[id]
	if dp.Flags().NoRecordedValue() {
		// A staleness marker (e.g. the Prometheus receiver when a target
		// disappears): the source says the series has gone. Retire it.
		if mm != nil {
			p.retire(id)
		}
		p.eng.forget(id)
		return true
	}
	created := mm == nil
	if created {
		mm = p.newMeta(id, m, dp, res, resKey, scope, schemaURL, arrival)
		p.meta[id] = mm
	}
	mm.lastSeen = max(mm.lastSeen, arrival)
	s := core.Sample{Series: id, EventNs: int64(dp.Timestamp()), ArrivalNs: arrival, Seq: seqOf(attrs),
		Value: numberValue(dp), Class: mm.class}
	if mm.typ == pmetric.MetricTypeSum && mm.temporality == pmetric.AggregationTemporalityCumulative {
		s.StartNs = int64(dp.StartTimestamp())
		mm.lastStart = max(mm.lastStart, s.StartNs) // start of the current epoch, for runs and summaries
	}
	if p.cold != nil {
		p.cold.advance(arrival) // close the micro-batch before records at its boundary (as closed_loop.rs)
	}
	overflowBefore := p.eng.f.Stats().OverflowSeries
	p.cur, p.curID, p.curMeta, p.matched, p.inObs = dp, id, mm, false, true
	ok = p.eng.observe(&s, p)
	p.inObs, p.curMeta = false, nil
	if !ok {
		v := uncheckedVerdict(p.eng.table.Version())
		p.va.put(attrs, &v)
		if p.cfg.StaleMarkers {
			mm.stale.add(p.va.key(&v))
		}
		for _, k := range p.cfg.RemoveAttributes {
			attrs.Remove(k)
		}
		// The filter was reset; metadata for other series is kept and
		// refreshed by their next points.
		return true
	}
	if created && p.eng.f.Stats().OverflowSeries != overflowBefore {
		delete(p.meta, id) // beyond the cap: no state, so no metadata either
	}
	if p.matched {
		for _, k := range p.cfg.RemoveAttributes {
			attrs.Remove(k)
		}
	}
	return p.matched
}

func (p *metricsProcessor) retire(id uint64) {
	p.eng.guarded(func() { p.eng.f.Retire(id, p) })
	delete(p.meta, id)
	p.eng.retired++
	if p.cold != nil {
		p.cold.retired(id)
	}
}

// sweep retires series unseen for their retention period, at most once per
// tick interval. Staleness due by now fires first, and a series is retired
// only once its Missing record has been reported (see expired); it is then
// buried so that, if it returns, its first sample still carries MISSING.
// Called with eng.mu held.
func (p *metricsProcessor) sweep(now int64) {
	e := p.eng
	if e.retainF == 0 || now-e.lastSweep < int64(p.cfg.TickInterval) {
		return
	}
	e.lastSweep = now
	e.guarded(func() { e.f.Tick(now, p) })
	for id, m := range p.meta {
		if expired(now-m.lastSeen, m.retainNs, m.missing) {
			if m.missing {
				e.bury(id)
			}
			p.retire(id)
		}
	}
}

// drainGauges appends the cold path's drain gauges of its last reply, once
// per reply (drain.go).
func (p *metricsProcessor) drainGauges(md pmetric.Metrics) {
	if p.cold == nil {
		return
	}
	if g, at := p.cold.takeDrain(); g != nil {
		appendDrainGauges(md, g, at)
	}
}

// tick fires staleness without traffic and forwards any records produced.
func (p *metricsProcessor) tick(ctx context.Context) {
	e := p.eng
	e.mu.Lock()
	now := e.now()
	p.out = newOutMetrics(p.va, p.cfg.StaleMarkers)
	if p.cold != nil {
		p.cold.advance(now) // close the micro-batch before records at its boundary
	}
	if now != 0 {
		e.guarded(func() { e.f.Tick(now, p) })
	}
	p.sweep(now)
	md := pmetric.NewMetrics()
	p.out.moveTo(md)
	p.out = nil
	p.drainGauges(md)
	e.flushTelemetry(ctx)
	e.mu.Unlock()
	if md.DataPointCount() > 0 {
		if err := p.next.ConsumeMetrics(ctx, md); err != nil {
			p.logger.Warn("plausibility: forwarding tick records failed", zap.Error(err))
		}
	}
}

func (p *metricsProcessor) start(context.Context, component.Host) error {
	p.stop = make(chan struct{})
	runTicker(p.cfg.TickInterval, p.stop, &p.wg, func() { p.tick(context.Background()) })
	if p.cold != nil {
		p.cold.start()
	}
	return nil
}

// shutdown stops the ticker and flushes pending runs, summaries and held runs.
func (p *metricsProcessor) shutdown(ctx context.Context) error {
	if p.stop != nil {
		close(p.stop)
		p.wg.Wait()
		p.stop = nil
	}
	if p.cold != nil {
		p.cold.shutdown()
	}
	e := p.eng
	e.mu.Lock()
	p.out = newOutMetrics(p.va, p.cfg.StaleMarkers)
	e.guarded(func() { e.f.Flush(p) })
	md := pmetric.NewMetrics()
	p.out.moveTo(md)
	p.out = nil
	e.flushTelemetry(ctx)
	e.mu.Unlock()
	if md.DataPointCount() > 0 {
		return p.next.ConsumeMetrics(ctx, md)
	}
	return nil
}

// outMetrics builds the synthesized output: per resource, one scope
// ("plausibility"), and per metric name the points for runs, summaries, held
// runs and Missing records.
type outMetrics struct {
	va           verdictAttrs
	staleMarkers bool
	md           pmetric.Metrics
	resources    map[uint64]pmetric.ResourceMetrics
	scopes       map[uint64]pmetric.ScopeMetrics
	metrics      map[outKey]pmetric.Metric
	// Original scopes and metrics, for staleness markers (stale.go).
	origScopes  map[origKey]pmetric.ScopeMetrics
	origMetrics map[origMetricKey]pmetric.Metric
}

type outKey struct {
	res  uint64
	name string
}

const scopeName = "github.com/adrianco/plausibility/go/processor/plausibilityprocessor"

func newOutMetrics(va verdictAttrs, staleMarkers bool) *outMetrics {
	return &outMetrics{va: va, staleMarkers: staleMarkers, md: pmetric.NewMetrics(),
		resources: map[uint64]pmetric.ResourceMetrics{}, scopes: map[uint64]pmetric.ScopeMetrics{}, metrics: map[outKey]pmetric.Metric{}}
}

// resource returns the output ResourceMetrics for m's resource.
func (o *outMetrics) resource(m *metricMeta) pmetric.ResourceMetrics {
	rm, ok := o.resources[m.resKey]
	if !ok {
		rm = o.md.ResourceMetrics().AppendEmpty()
		m.res.CopyTo(rm.Resource().Attributes())
		o.resources[m.resKey] = rm
	}
	return rm
}

func (o *outMetrics) scope(m *metricMeta) pmetric.ScopeMetrics {
	sm, ok := o.scopes[m.resKey]
	if !ok {
		sm = o.resource(m).ScopeMetrics().AppendEmpty()
		sm.Scope().SetName(scopeName)
		o.scopes[m.resKey] = sm
	}
	return sm
}

// metric returns the output metric of this name and shape for m's resource.
func (o *outMetrics) metric(m *metricMeta, name string, typ pmetric.MetricType) pmetric.Metric {
	key := outKey{m.resKey, name}
	om, ok := o.metrics[key]
	if !ok {
		om = o.scope(m).Metrics().AppendEmpty()
		om.SetName(name)
		switch typ {
		case pmetric.MetricTypeSum:
			om.SetDescription(m.desc)
			om.SetUnit(m.unit)
			s := om.SetEmptySum()
			s.SetAggregationTemporality(m.temporality)
			s.SetIsMonotonic(m.monotonic)
		case pmetric.MetricTypeSummary:
			om.SetUnit(m.unit)
			om.SetDescription("plausibility summary of " + m.name)
			om.SetEmptySummary()
		default:
			if name == m.name {
				om.SetDescription(m.desc)
				om.SetUnit(m.unit)
			}
			om.SetEmptyGauge()
		}
		o.metrics[key] = om
	}
	return om
}

func (o *outMetrics) point(m *metricMeta) pmetric.NumberDataPoint {
	om := o.metric(m, m.name, m.typ)
	if m.typ == pmetric.MetricTypeSum {
		return om.Sum().DataPoints().AppendEmpty()
	}
	return om.Gauge().DataPoints().AppendEmpty()
}

func ts(ns int64) pcommon.Timestamp { return pcommon.Timestamp(uint64(max(ns, 0))) }

// record turns a Run, Summary, held run or Missing record into OTLP:
//
//   - Run and held run: a point on the original metric with the run's value,
//     timestamp last_ns, and plausibility.count.
//   - Summary: a point on the original metric with value = last (so the
//     series stays continuous), plus a point on the Summary metric
//     "plausibility.summary" (attribute metric.name) with count, sum and
//     quantiles 0, 0.5, 0.9, 0.99 and 1 estimated from the sketch.
//   - Missing: a gauge "plausibility.missing" = 1 at deadline_ns with the
//     series' attributes and metric.name; with stale_markers, also
//     NoRecordedValue points on the original metric (see stale.go).
//
// All carry the verdict attributes (ADR 2). Timestamps of aggregate records
// are arrival times (the filter's clock), as in the record.
func (o *outMetrics) record(m *metricMeta, r *core.Record) {
	switch r.Kind {
	case core.RecordRun, core.RecordSummary:
		dp := o.point(m)
		m.attrs.CopyTo(dp.Attributes())
		o.va.put(dp.Attributes(), &r.Verdict)
		dp.Attributes().PutInt(attrCount, int64(min(r.Count, math.MaxInt64)))
		dp.SetTimestamp(ts(r.LastNs))
		if m.typ == pmetric.MetricTypeSum {
			if m.temporality == pmetric.AggregationTemporalityCumulative {
				dp.SetStartTimestamp(ts(m.lastStart))
			} else {
				dp.SetStartTimestamp(ts(r.FirstNs))
			}
		}
		if r.Kind == core.RecordRun {
			dp.SetDoubleValue(r.Value)
			return
		}
		dp.SetDoubleValue(r.Last)
		sp := o.metric(m, "plausibility.summary", pmetric.MetricTypeSummary).Summary().DataPoints().AppendEmpty()
		m.attrs.CopyTo(sp.Attributes())
		sp.Attributes().PutStr(attrMetricName, m.name)
		o.va.put(sp.Attributes(), &r.Verdict)
		sp.SetStartTimestamp(ts(r.FirstNs))
		sp.SetTimestamp(ts(r.LastNs))
		sp.SetCount(r.Count)
		sp.SetSum(r.Sum)
		for _, q := range []float64{0, 0.5, 0.9, 0.99, 1} {
			qv := sp.QuantileValues().AppendEmpty()
			qv.SetQuantile(q)
			qv.SetValue(SketchQuantile(r.Sketch, r.Min, r.Max, q))
		}
	case core.RecordMissing:
		dp := o.metric(m, "plausibility.missing", pmetric.MetricTypeGauge).Gauge().DataPoints().AppendEmpty()
		m.attrs.CopyTo(dp.Attributes())
		dp.Attributes().PutStr(attrMetricName, m.name)
		o.va.put(dp.Attributes(), &r.Verdict)
		dp.SetTimestamp(ts(r.DeadlineNs))
		dp.SetIntValue(1)
		if o.staleMarkers {
			o.markStale(m, r.DeadlineNs)
		}
	case core.RecordSample:
		// A Sample record for a point not in this batch cannot occur: the
		// core emits Sample records only for the sample being observed.
	}
}

func (o *outMetrics) moveTo(md pmetric.Metrics) {
	if o.md.ResourceMetrics().Len() > 0 {
		o.md.ResourceMetrics().MoveAndAppendTo(md.ResourceMetrics())
	}
}

// SketchQuantile estimates quantile q from a summary sketch: negative values
// are represented by min, zeros by 0, each bin by the midpoint of its
// bucket, and non-finite values are ignored. The result is clamped to
// [min, max]. NaN if the sketch holds no finite values.
func SketchQuantile(s *core.Sketch, lo, hi float64, q float64) float64 {
	if s == nil {
		return math.NaN()
	}
	total := uint64(s.Negative) + uint64(s.Zero)
	for i := 0; i < s.Len(); i++ {
		_, c := s.Bin(i)
		total += uint64(c)
	}
	if total == 0 {
		return math.NaN()
	}
	rank := uint64(q * float64(total-1))
	var v float64
	switch {
	case rank < uint64(s.Negative):
		v = lo
	case rank < uint64(s.Negative)+uint64(s.Zero):
		v = 0
	default:
		rank -= uint64(s.Negative) + uint64(s.Zero)
		for i := 0; i < s.Len(); i++ {
			ix, c := s.Bin(i)
			if rank < uint64(c) {
				low := math.Float64frombits(uint64(ix>>5)<<52 | uint64(ix&31)<<47)
				v = low * (1 + 1.0/64)
				break
			}
			rank -= uint64(c)
		}
	}
	if !math.IsNaN(lo) && v < lo {
		v = lo
	}
	if !math.IsNaN(hi) && v > hi {
		v = hi
	}
	return v
}
