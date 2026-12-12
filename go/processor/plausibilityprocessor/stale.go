package plausibilityprocessor

import (
	"sort"

	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/pmetric"

	"github.com/adrianco/plausibility/go/core"
)

// Staleness markers on MISSING (Config.StaleMarkers).
//
// When a series goes silent the processor emits plausibility.missing, but the
// last in-place point it exported for the series would otherwise stay
// exposed behind a pull exporter (the Prometheus exporter keeps it until
// metric_expiration), delaying absent(). With stale markers on, a Missing
// record also emits a NoRecordedValue point on the original metric for each
// distinct verdict-attribute combination recently exported in place. The
// Prometheus exporter deletes a registered series when a NoRecordedValue
// point with the same signature arrives: scope name, version, schema URL and
// attributes; metric name and type; point attributes; resource attributes.
// So each marker reproduces exactly the identity of the in-place points:
// same resource, a ScopeMetrics with the original scope, the original metric
// name, type, temporality and monotonicity, and attributes = the point's
// original attributes minus remove_attributes minus the written verdict
// attributes, plus the verdict attributes of that combination.
//
// Limitations: synthesized run and summary points (emitted in the
// processor's own scope, carrying plausibility.count) are not marked stale;
// only in-place points are. Attributes that vary per point and are not
// listed in remove_attributes (such as seq) are captured from the series'
// first point only, so later points' identities cannot be matched. At most
// staleSlots distinct verdict combinations are remembered per series (the
// most recent ones); with per-point verdict attributes such as lag_ms or
// suppressed selected, older combinations are not marked.

// staleSlots is the number of verdict-attribute combinations remembered per
// series for staleness markers.
const staleSlots = 4

// staleSet is a fixed-size ring of distinct verdict-attribute combinations
// (verdicts with the fields not written zeroed). It never allocates.
type staleSet struct {
	v    [staleSlots]core.Verdict
	n    uint8 // entries in use
	next uint8 // ring position of the next insertion
}

func (s *staleSet) add(v core.Verdict) {
	for i := uint8(0); i < s.n; i++ {
		if s.v[i] == v {
			return
		}
	}
	s.v[s.next] = v
	s.next = (s.next + 1) % staleSlots
	if s.n < staleSlots {
		s.n++
	}
}

func (s *staleSet) reset() { s.n, s.next = 0, 0 }

// key keeps only the verdict fields written by put, so that verdicts that
// produce identical attributes compare equal.
func (a verdictAttrs) key(v *core.Verdict) core.Verdict {
	var k core.Verdict
	if a&1 != 0 {
		k.Confidence = v.Confidence
	}
	if a&2 != 0 {
		k.Flags = v.Flags
	}
	if a&4 != 0 {
		k.Action = v.Action
	}
	if a&8 != 0 {
		k.Suppressed = v.Suppressed
	}
	if a&16 != 0 {
		k.LagMs = v.LagMs
	}
	if a&32 != 0 {
		k.Rung = v.Rung
	}
	if a&64 != 0 {
		k.ThresholdVersion = v.ThresholdVersion
	}
	return k
}

// keys lists the attribute keys written by put.
func (a verdictAttrs) keys() []string {
	all := [...]string{attrConfidence, attrFlags, attrAction, attrSuppressed, attrLagMs, attrRung, attrThresholdVersion}
	var ks []string
	for i, k := range all {
		if a&(1<<i) != 0 {
			ks = append(ks, k)
		}
	}
	return ks
}

// scopeKey hashes a scope's identity (name, version, schema URL, attributes).
func scopeKey(scope pcommon.InstrumentationScope, schemaURL string) uint64 {
	x := fnvString(fnvOffset, scope.Name())
	x = fnvString(x, "\x1f")
	x = fnvString(x, scope.Version())
	x = fnvString(x, "\x1f")
	x = fnvString(x, schemaURL)
	var pairs []kv
	scope.Attributes().Range(func(k string, v pcommon.Value) bool {
		pairs = append(pairs, kv{k, v.AsString()})
		return true
	})
	sort.Slice(pairs, func(i, j int) bool { return pairs[i].k < pairs[j].k })
	for _, p := range pairs {
		x = fnvString(x, "\x1f")
		x = fnvString(x, p.k)
		x = fnvString(x, "=")
		x = fnvString(x, p.v)
	}
	return x
}

// captureStale records, once per series, what a staleness marker needs to
// reproduce the identity of the series' in-place points.
func (p *metricsProcessor) captureStale(mm *metricMeta, dp pmetric.NumberDataPoint, scope pcommon.InstrumentationScope, schemaURL string) {
	mm.scopeSchemaURL = schemaURL
	mm.scopeAttrs = pcommon.NewMap()
	scope.Attributes().CopyTo(mm.scopeAttrs)
	mm.scopeKey = scopeKey(scope, schemaURL)
	mm.passAttrs = pcommon.NewMap()
	dp.Attributes().CopyTo(mm.passAttrs)
	for _, k := range p.cfg.RemoveAttributes {
		mm.passAttrs.Remove(k)
	}
	for _, k := range p.va.keys() {
		mm.passAttrs.Remove(k)
	}
}

// origKey identifies an original-scope ScopeMetrics in the output.
type origKey struct {
	res, scope uint64
}

// origMetricKey identifies an original metric in an original scope.
type origMetricKey struct {
	origKey
	name string
	typ  pmetric.MetricType
}

// origMetric returns the output metric with m's original name and shape, in
// a ScopeMetrics with m's original scope, under m's resource.
func (o *outMetrics) origMetric(m *metricMeta) pmetric.Metric {
	if o.origScopes == nil { // created on first use: most batches carry no Missing record
		o.origScopes = map[origKey]pmetric.ScopeMetrics{}
		o.origMetrics = map[origMetricKey]pmetric.Metric{}
	}
	sk := origKey{m.resKey, m.scopeKey}
	key := origMetricKey{sk, m.name, m.typ}
	if om, ok := o.origMetrics[key]; ok {
		return om
	}
	sm, ok := o.origScopes[sk]
	if !ok {
		sm = o.resource(m).ScopeMetrics().AppendEmpty()
		sm.SetSchemaUrl(m.scopeSchemaURL)
		sm.Scope().SetName(m.scopeName)
		sm.Scope().SetVersion(m.scopeVersion)
		m.scopeAttrs.CopyTo(sm.Scope().Attributes())
		o.origScopes[sk] = sm
	}
	om := sm.Metrics().AppendEmpty()
	om.SetName(m.name)
	om.SetDescription(m.desc)
	om.SetUnit(m.unit)
	if m.typ == pmetric.MetricTypeSum {
		s := om.SetEmptySum()
		s.SetAggregationTemporality(m.temporality)
		s.SetIsMonotonic(m.monotonic)
	} else {
		om.SetEmptyGauge()
	}
	o.origMetrics[key] = om
	return om
}

// markStale appends one NoRecordedValue point per remembered verdict
// combination of m at the Missing deadline, then forgets the combinations.
func (o *outMetrics) markStale(m *metricMeta, deadlineNs int64) {
	if m.stale.n == 0 || m.passAttrs == (pcommon.Map{}) {
		return
	}
	om := o.origMetric(m)
	for i := uint8(0); i < m.stale.n; i++ {
		var dp pmetric.NumberDataPoint
		if m.typ == pmetric.MetricTypeSum {
			dp = om.Sum().DataPoints().AppendEmpty()
			if m.temporality == pmetric.AggregationTemporalityCumulative {
				dp.SetStartTimestamp(ts(m.lastStart))
			}
		} else {
			dp = om.Gauge().DataPoints().AppendEmpty()
		}
		m.passAttrs.CopyTo(dp.Attributes())
		o.va.put(dp.Attributes(), &m.stale.v[i])
		dp.SetTimestamp(ts(deadlineNs))
		dp.SetFlags(pmetric.DefaultDataPointFlags.WithNoRecordedValue(true))
	}
	m.stale.reset()
}
