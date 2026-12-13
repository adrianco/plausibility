package plausibilityprocessor

import (
	"bytes"
	"strconv"
	"strings"

	"go.opentelemetry.io/collector/pdata/pmetric"
)

// Drain gauges (ADR 18; docs/spec/cold-path.md, "Planned drains").
//
// Once a drain has been declared, every reply of the cold path carries its
// drain gauges in Prometheus text format: plausibility_drain_active and
// plausibility_drain_overdue, labels component and zone, one point per
// component instance, 1 while a drain of the instance is open (overdue: and
// past its restore deadline), 0 otherwise. The generated absent() rules
// (deploy/prometheus/rules/plausibility-absent.yml) query them by these
// names and labels. The metrics processor appends them to its output, once
// per reply (each batch interval), as OTLP gauges with those exact names on
// a resource with service.name "plausibility": the Prometheus exporter maps
// an underscore name without unit to itself (no unit or _total suffix), and
// the attributes become the labels. Collector self-telemetry would prefix
// the names (otelcol_), so it is not used. If the cold path stops replying,
// no more points are appended and the exporter expires the series
// (metric_expiration, default 5 m), after which the absent rules are no
// longer suppressed by a drain (fail-open).

const (
	drainActive  = "plausibility_drain_active"
	drainOverdue = "plausibility_drain_overdue"
)

type drainGauge struct {
	name            string // drainActive or drainOverdue
	component, zone string
	value           float64
}

// parseDrainExposition reads the drain gauges from Prometheus text
// exposition; comments, other metrics and malformed lines are skipped.
func parseDrainExposition(b []byte) []drainGauge {
	out := []drainGauge{}
	for _, line := range bytes.Split(b, []byte{'\n'}) {
		l := strings.TrimSpace(string(line))
		if l == "" || l[0] == '#' {
			continue
		}
		open, end := strings.IndexByte(l, '{'), strings.LastIndexByte(l, '}')
		if open < 0 || end < open {
			continue
		}
		name := l[:open]
		if name != drainActive && name != drainOverdue {
			continue
		}
		f := strings.Fields(l[end+1:])
		if len(f) == 0 {
			continue
		}
		v, err := strconv.ParseFloat(f[0], 64)
		if err != nil {
			continue
		}
		labels, ok := parseLabels(l[open+1 : end])
		if !ok {
			continue
		}
		out = append(out, drainGauge{name: name, component: labels["component"], zone: labels["zone"], value: v})
	}
	return out
}

// parseLabels reads `k="v",k2="v2"` (values Go/Prometheus-escaped).
func parseLabels(s string) (map[string]string, bool) {
	m := map[string]string{}
	for s = strings.TrimSpace(s); s != ""; {
		eq := strings.IndexByte(s, '=')
		if eq < 0 || eq+1 >= len(s) || s[eq+1] != '"' {
			return nil, false
		}
		key := strings.TrimSpace(s[:eq])
		rest := s[eq+1:]
		i := 1
		for i < len(rest) && rest[i] != '"' {
			if rest[i] == '\\' {
				i++
			}
			i++
		}
		if i >= len(rest) {
			return nil, false
		}
		v, err := strconv.Unquote(rest[:i+1])
		if err != nil {
			return nil, false
		}
		m[key] = v
		s = strings.TrimSpace(rest[i+1:])
		s = strings.TrimPrefix(s, ",")
		s = strings.TrimSpace(s)
	}
	return m, true
}

// appendDrainGauges adds the gauges to md, stamped at stream time at.
func appendDrainGauges(md pmetric.Metrics, gauges []drainGauge, at int64) {
	if len(gauges) == 0 {
		return
	}
	rm := md.ResourceMetrics().AppendEmpty()
	rm.Resource().Attributes().PutStr("service.name", "plausibility")
	sm := rm.ScopeMetrics().AppendEmpty()
	sm.Scope().SetName(scopeName)
	for _, name := range []string{drainActive, drainOverdue} {
		var dps pmetric.NumberDataPointSlice
		have := false
		for _, g := range gauges {
			if g.name != name {
				continue
			}
			if !have {
				have = true
				m := sm.Metrics().AppendEmpty()
				m.SetName(name)
				if name == drainActive {
					m.SetDescription("1 while a declared drain (shift_traffic, scale to zero) of the component instance is open.")
				} else {
					m.SetDescription("1 while an open drain is past its declared restore deadline.")
				}
				dps = m.SetEmptyGauge().DataPoints()
			}
			dp := dps.AppendEmpty()
			dp.SetTimestamp(ts(at))
			dp.SetDoubleValue(g.value)
			dp.Attributes().PutStr("component", g.component)
			dp.Attributes().PutStr("zone", g.zone)
		}
	}
}
