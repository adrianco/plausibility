package plausibilityprocessor

import (
	"context"
	"encoding/json"
	"math"
	"strconv"
	"strings"
	"sync"

	"go.opentelemetry.io/collector/component"
	"go.opentelemetry.io/collector/consumer"
	"go.opentelemetry.io/collector/pdata/pcommon"
	"go.opentelemetry.io/collector/pdata/plog"
	"go.uber.org/zap"

	"github.com/adrianco/plausibility/go/core"
)

// Logs: each log record's (resource, scope, severity, body template) is a
// series with value 1. The body template replaces every whitespace-separated
// token containing a digit with "*", so "user 42 timed out after 3001ms"
// and "user 7 timed out after 12ms" are one series. At the dedup rung
// repeated log lines collapse into runs (one record with plausibility.count),
// at summarise into one record per window, and at sample one in sample_keep
// is kept, with suppression always visible on the record that stands for it.

type logMeta struct {
	res          pcommon.Map
	resKey       uint64
	scopeName    string
	scopeVersion string
	severity     plog.SeverityNumber
	sevText      string
	template     string
	lastBody     string
	lastSeen     int64
	retainNs     int64
	missing      bool // Missing reported and the series has not returned
}

type logsProcessor struct {
	cfg    *Config
	eng    *engine
	next   consumer.Logs
	logger *zap.Logger
	meta   map[uint64]*logMeta
	va     verdictAttrs

	cur     plog.LogRecord
	curID   uint64
	curMeta *logMeta
	matched bool
	inObs   bool
	out     *outLogs

	cold       *coldClient // nil without cold.endpoint
	intervalNs int64       // expected interval of a log series (cold-path context)

	stop chan struct{}
	wg   sync.WaitGroup
}

func newLogsProcessor(cfg *Config, logger *zap.Logger, clock Clock, tel *telemetry, next consumer.Logs) (*logsProcessor, error) {
	t, err := cfg.logsTable()
	if err != nil {
		return nil, err
	}
	va, err := verdictMask(cfg.VerdictAttributes)
	if err != nil {
		return nil, err
	}
	p := &logsProcessor{cfg: cfg, va: verdictAttrs(va), eng: newEngine("logs", t, cfg.MaxSeries, cfg.RetentionFactor, cfg.UseArrivalAttribute, logger, clock, tel),
		next: next, logger: logger, meta: map[uint64]*logMeta{}}
	if cfg.Cold.Endpoint != "" {
		spec, err := cfg.logsSpec()
		if err != nil {
			return nil, err
		}
		if p.cold, err = newColdClient("logs", cfg.Cold, p.eng, spec, logger); err != nil {
			return nil, err
		}
		p.intervalNs = spec.Default.Config.ExpectedIntervalNs
		p.eng.coldStats = &p.cold.stats
	}
	if onNewLogs != nil {
		onNewLogs(p)
	}
	return p, nil
}

// onNewLogs is a test hook.
var onNewLogs func(*logsProcessor)

// Template returns the body template of a log line.
func Template(body string) string {
	f := strings.Fields(body)
	for i, t := range f {
		if strings.ContainsAny(t, "0123456789") {
			f[i] = "*"
		}
	}
	return strings.Join(f, " ")
}

func logSeriesID(res pcommon.Map, scope string, sev plog.SeverityNumber, sevText, template string) uint64 {
	var h hasher
	h.add(res)
	h.pairs = append(h.pairs, kv{"log.scope", scope}, kv{"log.severity", strconv.Itoa(int(sev)) + "/" + sevText},
		kv{"log.template", template})
	return h.sum("log")
}

// Emit receives core records (core.Sink).
func (p *logsProcessor) Emit(r *core.Record) {
	r = p.eng.carry(r)
	p.eng.count(r)
	if p.cold != nil {
		p.cold.record(r)
	}
	if p.inObs && r.Kind == core.RecordSample && r.Series == p.curID && !p.matched {
		p.matched = true
		if m := p.curMeta; m != nil {
			m.missing = false
		}
		p.va.put(p.cur.Attributes(), &r.Verdict)
		return
	}
	if m := p.meta[r.Series]; m != nil {
		m.missing = r.Kind == core.RecordMissing
		p.out.record(m, r, p.cfg.Logs.EmitMissing)
	}
}

func (p *logsProcessor) processLogs(ctx context.Context, ld plog.Logs) (plog.Logs, error) {
	e := p.eng
	e.mu.Lock()
	defer e.mu.Unlock()
	now := e.clock.Now().UnixNano()
	p.out = &outLogs{va: p.va, ld: plog.NewLogs(), scopes: map[uint64]plog.ScopeLogs{}}
	var drop []bool
	rls := ld.ResourceLogs()
	for i := 0; i < rls.Len(); i++ {
		rl := rls.At(i)
		res := rl.Resource().Attributes()
		resKey := SeriesID("", res)
		sls := rl.ScopeLogs()
		for j := 0; j < sls.Len(); j++ {
			sl := sls.At(j)
			lrs := sl.LogRecords()
			drop = drop[:0]
			for k := 0; k < lrs.Len(); k++ {
				drop = append(drop, !p.processRecord(lrs.At(k), res, resKey, sl.Scope(), now))
			}
			d := 0
			lrs.RemoveIf(func(plog.LogRecord) bool { d++; return drop[d-1] })
		}
	}
	p.sweep(e.now())
	p.out.moveTo(ld)
	p.out = nil
	e.flushTelemetry(ctx)
	return ld, nil
}

func (p *logsProcessor) processRecord(lr plog.LogRecord, res pcommon.Map, resKey uint64, scope pcommon.InstrumentationScope, now int64) bool {
	body := lr.Body().AsString()
	tpl := Template(body)
	id := logSeriesID(res, scope.Name(), lr.SeverityNumber(), lr.SeverityText(), tpl)
	arrival := p.eng.arrival(lr.Attributes(), now)
	m := p.meta[id]
	created := false
	if m == nil {
		m = &logMeta{res: pcommon.NewMap(), resKey: resKey, scopeName: scope.Name(), scopeVersion: scope.Version(),
			severity: lr.SeverityNumber(), sevText: lr.SeverityText(), template: tpl, retainNs: p.eng.retention(id, 0)}
		res.CopyTo(m.res)
		p.meta[id] = m
		created = true
	}
	m.lastBody = body
	m.lastSeen = max(m.lastSeen, arrival)
	ev := lr.Timestamp()
	if ev == 0 {
		ev = lr.ObservedTimestamp()
	}
	s := core.Sample{Series: id, EventNs: int64(ev), ArrivalNs: arrival, Seq: seqOf(lr.Attributes()), Value: 1}
	if p.cold != nil {
		p.cold.advance(arrival) // close the micro-batch before records at its boundary
	}
	overflowBefore := p.eng.f.Stats().OverflowSeries
	p.cur, p.curID, p.curMeta, p.matched, p.inObs = lr, id, m, false, true
	ok := p.eng.observe(&s, p)
	p.inObs, p.curMeta = false, nil
	if !ok {
		v := uncheckedVerdict(p.eng.table.Version())
		p.va.put(lr.Attributes(), &v)
		return true
	}
	if created && p.eng.f.Stats().OverflowSeries != overflowBefore {
		delete(p.meta, id) // beyond the cap: no state, so no metadata either
	} else if created && p.cold != nil {
		p.declare(id, m, arrival)
	}
	return p.matched
}

// declare tells the cold path about a new log series, as context lines
// (truth.jsonl kinds, cold-path.md "Inputs"): a "series" line (signal log,
// kind delta, as the simulator declares its log-template series), so that
// the cold path checks it and publishes cold flags and validity for it, and
// a "log" line with its template, which the cold path embeds and clusters
// ("Template clustering"); the cluster ids come back in the table's
// clusters map, keyed by these series ids. The class is that of every log
// series (0). Component is the resource's service.name, zone its zone or
// cloud.availability_zone attribute ("global" if neither).
func (p *logsProcessor) declare(id uint64, m *logMeta, at int64) {
	comp, zone := "unknown", "global"
	if v, ok := m.res.Get("service.name"); ok && v.AsString() != "" {
		comp = v.AsString()
	}
	for _, k := range []string{"zone", "cloud.availability_zone"} {
		if v, ok := m.res.Get(k); ok && v.AsString() != "" {
			zone = v.AsString()
			break
		}
	}
	sev := m.sevText
	if sev == "" {
		sev = m.severity.String()
	}
	sid := strconv.FormatUint(id, 10)
	series, _ := json.Marshal(map[string]any{"kind": "series", "series": sid, "name": comp + ".log." + m.template,
		"zone": zone, "component": comp, "signal": "log", "metric_kind": "delta", "expected_interval_ns": p.intervalNs})
	log, _ := json.Marshal(map[string]any{"kind": "log", "at_ns": at, "zone": zone, "component": comp, "series": sid,
		"template_id": 0, "severity": sev, "body": m.template, "count": 1})
	p.cold.addContext(series)
	p.cold.addContext(log)
	p.cold.class(id, 0)
}

func (p *logsProcessor) sweep(now int64) {
	e := p.eng
	if e.retainF == 0 || now-e.lastSweep < int64(p.cfg.TickInterval) {
		return
	}
	e.lastSweep = now
	e.guarded(func() { e.f.Tick(now, p) }) // staleness due fires before any retire
	for id, m := range p.meta {
		if expired(now-m.lastSeen, m.retainNs, m.missing) {
			if m.missing {
				e.bury(id)
			}
			e.guarded(func() { e.f.Retire(id, p) })
			if p.cold != nil {
				p.cold.retired(id)
			}
			delete(p.meta, id)
			e.retired++
		}
	}
}

func (p *logsProcessor) tick(ctx context.Context) {
	e := p.eng
	e.mu.Lock()
	now := e.now()
	p.out = &outLogs{va: p.va, ld: plog.NewLogs(), scopes: map[uint64]plog.ScopeLogs{}}
	if p.cold != nil {
		p.cold.advance(now) // close the micro-batch before records at its boundary
	}
	if now != 0 {
		e.guarded(func() { e.f.Tick(now, p) })
	}
	p.sweep(now)
	ld := plog.NewLogs()
	p.out.moveTo(ld)
	p.out = nil
	e.flushTelemetry(ctx)
	e.mu.Unlock()
	if ld.LogRecordCount() > 0 {
		if err := p.next.ConsumeLogs(ctx, ld); err != nil {
			p.logger.Warn("plausibility: forwarding tick records failed", zap.Error(err))
		}
	}
}

func (p *logsProcessor) start(context.Context, component.Host) error {
	p.stop = make(chan struct{})
	runTicker(p.cfg.TickInterval, p.stop, &p.wg, func() { p.tick(context.Background()) })
	if p.cold != nil {
		p.cold.start()
	}
	return nil
}

func (p *logsProcessor) shutdown(ctx context.Context) error {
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
	p.out = &outLogs{va: p.va, ld: plog.NewLogs(), scopes: map[uint64]plog.ScopeLogs{}}
	e.guarded(func() { e.f.Flush(p) })
	ld := plog.NewLogs()
	p.out.moveTo(ld)
	p.out = nil
	e.flushTelemetry(ctx)
	e.mu.Unlock()
	if ld.LogRecordCount() > 0 {
		return p.next.ConsumeLogs(ctx, ld)
	}
	return nil
}

type outLogs struct {
	va     verdictAttrs
	ld     plog.Logs
	scopes map[uint64]plog.ScopeLogs
}

// record emits a run, summary or held run as one log record standing for
// count lines (body: the most recent line of the template), and Missing as
// a "plausibility.missing" record if enabled.
func (o *outLogs) record(m *logMeta, r *core.Record, emitMissing bool) {
	if r.Kind == core.RecordMissing && !emitMissing {
		return
	}
	sl, ok := o.scopes[m.resKey]
	if !ok {
		rl := o.ld.ResourceLogs().AppendEmpty()
		m.res.CopyTo(rl.Resource().Attributes())
		sl = rl.ScopeLogs().AppendEmpty()
		sl.Scope().SetName(scopeName)
		o.scopes[m.resKey] = sl
	}
	lr := sl.LogRecords().AppendEmpty()
	lr.SetSeverityNumber(m.severity)
	lr.SetSeverityText(m.sevText)
	lr.Attributes().PutStr("log.template", m.template)
	lr.Attributes().PutStr("log.scope", m.scopeName)
	o.va.put(lr.Attributes(), &r.Verdict)
	switch r.Kind {
	case core.RecordMissing:
		lr.Body().SetStr("plausibility.missing")
		lr.SetTimestamp(ts(r.DeadlineNs))
	default:
		lr.Body().SetStr(m.lastBody)
		lr.Attributes().PutInt(attrCount, int64(min(r.Count, math.MaxInt64)))
		lr.SetTimestamp(ts(r.LastNs))
		lr.SetObservedTimestamp(ts(r.FirstNs))
	}
}

func (o *outLogs) moveTo(ld plog.Logs) {
	if o.ld.ResourceLogs().Len() > 0 {
		o.ld.ResourceLogs().MoveAndAppendTo(ld.ResourceLogs())
	}
}
