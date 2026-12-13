package plausibilityprocessor

import (
	"context"
	"encoding/json"
	"os"
	"sync"
	"sync/atomic"
	"time"

	"go.uber.org/zap"
	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"

	"github.com/adrianco/plausibility/go/core"
	"github.com/adrianco/plausibility/go/internal/corpus"
	"github.com/adrianco/plausibility/go/processor/coldpb"
)

// Cold-path client (ADR 8; docs/spec/cold-path.md, "gRPC service").
//
// With cold.endpoint set, the metrics processor and the logs processor each
// have a client (BatchRequest.pipeline "metrics" or "logs": the cold path
// keeps a state per pipeline, since each has its own table). A client
// copies every output record of the hot path, in the formats.md JSON
// encoding, into the current micro-batch, with the configuration class of
// each new series, the series it retires and any context lines (the logs
// processor declares its series and templates, logs.go declare). At each batch boundary in stream time (every
// cold.batch_interval; with use_arrival_attribute, stream time is the
// replayed arrival time) the batch is closed into a bounded ring (oldest
// dropped and counted when full), and a sender goroutine sends the ring to
// plausibility-cold-grpc. The table the cold path publishes in reply is
// parsed and installed with the same swap any table update uses
// (engine.install: validated, newer versions only).
//
// The hot path never waits for the cold path: the copy is made under the
// filter lock, the call on the sender goroutine. Fail-open (ADR 7): if the
// cold path is unreachable the ring keeps the newest batches for when it is
// back, calls are counted as errors, and the hot path runs on the last table;
// once its cold_valid_until_ns lapses, records carry UNCHECKED (hot-path.md
// section 8), exactly as with the in-process cold path stopped.
//
// The host table (the processor's own: threshold_table_file, default and
// metrics rules) goes with the first batch and whenever the cold path asks
// for it (it restarted), carrying the version of the table installed so
// that the cold path publishes newer ones.

// coldBatch is one micro-batch.
type coldBatch struct {
	boundary int64
	records  []byte
	classes  []*coldpb.SeriesClass
	retired  []uint64
	context  []byte
}

// coldStats are the client's counters, read by telemetry.
type coldStats struct {
	calls, errors, tables, rejected, dropped atomic.Int64
	// clusters is the size of the clusters map (series in template
	// clusters) in the last table installed, clusterIDs the distinct
	// clusters in it (logs pipeline).
	clusters, clusterIDs atomic.Int64
}

type coldClient struct {
	cfg    ColdConfig
	eng    *engine
	spec   core.TableSpec
	logger *zap.Logger
	conn   *grpc.ClientConn
	rpc    coldpb.ColdPathClient
	source string
	// pipeline is "metrics" or "logs": each has its own table, so the cold
	// path keeps a state per pipeline (BatchRequest.pipeline).
	pipeline string

	// Hot-path side, with eng.mu held.
	cur  coldBatch
	next int64 // next batch boundary (0 before stream time starts)

	mu       sync.Mutex
	ring     []coldBatch
	dropped  uint64 // dropped since the last successful call
	needBase bool
	inflight bool
	attempts uint64 // calls finished
	failed   bool   // the last call failed
	idle     *sync.Cond

	// The drain gauges of the last reply that carried them (metrics).
	drain    []drainGauge
	drainAt  int64 // stream time of the reply (its last batch boundary)
	drainNew bool  // not yet emitted

	wake chan struct{}
	stop chan struct{}
	wg   sync.WaitGroup

	stats coldStats
}

func newColdClient(pipeline string, cfg ColdConfig, e *engine, spec core.TableSpec, logger *zap.Logger) (*coldClient, error) {
	if cfg.BatchInterval == 0 {
		cfg.BatchInterval = time.Second
	}
	if cfg.Timeout == 0 {
		cfg.Timeout = 5 * time.Second
	}
	if cfg.RingBatches == 0 {
		cfg.RingBatches = 64
	}
	src := cfg.Source
	if src == "" {
		src, _ = os.Hostname()
	}
	// NewClient does no I/O: it connects lazily, so a cold path that is down
	// at start is just an error on the first call.
	conn, err := grpc.NewClient(cfg.Endpoint, grpc.WithTransportCredentials(insecure.NewCredentials()),
		grpc.WithDefaultCallOptions(grpc.MaxCallRecvMsgSize(256<<20), grpc.MaxCallSendMsgSize(256<<20)))
	if err != nil {
		return nil, errf("cold.endpoint: %v", err)
	}
	c := &coldClient{cfg: cfg, eng: e, spec: spec, logger: logger, conn: conn, rpc: coldpb.NewColdPathClient(conn),
		source: src, pipeline: pipeline, needBase: true, wake: make(chan struct{}, 1)}
	c.idle = sync.NewCond(&c.mu)
	return c, nil
}

// record copies an output record into the current batch (eng.mu held).
func (c *coldClient) record(r *core.Record) {
	c.cur.records = corpus.AppendRecord(c.cur.records, r)
	c.cur.records = append(c.cur.records, '\n')
}

// class notes the configuration class of a new series (eng.mu held).
func (c *coldClient) class(id uint64, class uint32) {
	c.cur.classes = append(c.cur.classes, &coldpb.SeriesClass{Series: id, Class: class})
}

// retired notes a series the processor retired (eng.mu held).
func (c *coldClient) retired(id uint64) { c.cur.retired = append(c.cur.retired, id) }

// addContext adds a truth.jsonl line to the batch's context (eng.mu held).
func (c *coldClient) addContext(line []byte) {
	c.cur.context = append(c.cur.context, line...)
	c.cur.context = append(c.cur.context, '\n')
}

// advance closes the current batch when stream time now has reached the
// next boundary (eng.mu held). Boundaries are multiples of the interval; a
// jump over several closes one batch, at the latest boundary passed.
func (c *coldClient) advance(now int64) {
	if now <= 0 {
		return
	}
	iv := int64(c.cfg.BatchInterval)
	if c.next == 0 {
		c.next = (now/iv + 1) * iv
		return
	}
	if now < c.next {
		return
	}
	b := now / iv * iv
	c.next = b + iv
	batch := c.cur
	batch.boundary = b
	c.cur = coldBatch{records: make([]byte, 0, cap(batch.records))}
	c.mu.Lock()
	c.ring = append(c.ring, batch)
	c.trim()
	c.mu.Unlock()
	select {
	case c.wake <- struct{}{}:
	default:
	}
}

// trim keeps the newest RingBatches batches, counting the dropped (c.mu held).
func (c *coldClient) trim() {
	if over := len(c.ring) - c.cfg.RingBatches; over > 0 {
		clear(c.ring[:over])
		c.ring = c.ring[over:]
		c.dropped += uint64(over)
		c.stats.dropped.Add(int64(over))
	}
}

func (c *coldClient) start() {
	c.stop = make(chan struct{})
	c.wg.Add(1)
	go func() {
		defer c.wg.Done()
		for {
			select {
			case <-c.stop:
				return
			case <-c.wake:
				c.send()
			}
		}
	}()
}

func (c *coldClient) shutdown() {
	if c.stop != nil {
		close(c.stop)
		c.wg.Wait()
		c.stop = nil
	}
	_ = c.conn.Close()
}

// waitIdle waits until every closed batch has been sent and its table
// installed, or a call has failed. For tests and exact replays.
func (c *coldClient) waitIdle() {
	c.mu.Lock()
	start := c.attempts
	for c.inflight || len(c.ring) > 0 {
		if c.failed && c.attempts > start {
			break
		}
		if !c.inflight {
			select {
			case c.wake <- struct{}{}:
			default:
			}
		}
		c.idle.Wait()
	}
	c.mu.Unlock()
}

// baseTable is the host table as a config line, versioned as the table
// installed now.
func (c *coldClient) baseTable() []byte {
	c.eng.mu.Lock()
	spec := c.spec
	spec.Version = c.eng.table.Version()
	c.eng.mu.Unlock()
	return corpus.AppendConfig(nil, &spec)
}

// send makes one call with every batch in the ring.
func (c *coldClient) send() {
	c.mu.Lock()
	batches := c.ring
	c.ring = nil
	dropped, needBase := c.dropped, c.needBase
	c.inflight = len(batches) > 0
	c.mu.Unlock()
	if len(batches) == 0 {
		c.idle.Broadcast()
		return
	}
	req := &coldpb.BatchRequest{Source: c.source, Pipeline: c.pipeline, DroppedBatches: dropped, Batches: make([]*coldpb.MicroBatch, len(batches))}
	for i := range batches {
		b := &batches[i]
		req.Batches[i] = &coldpb.MicroBatch{BoundaryNs: b.boundary, Records: b.records, Classes: b.classes, Retired: b.retired, Context: b.context}
	}
	if needBase {
		req.Batches[0].BaseTable = c.baseTable()
	}
	ctx, cancel := context.WithTimeout(context.Background(), c.cfg.Timeout)
	resp, err := c.rpc.Batch(ctx, req)
	cancel()
	c.stats.calls.Add(1)
	if err != nil {
		n := c.stats.errors.Add(1)
		if n == 1 || n%60 == 0 {
			c.logger.Warn("plausibility: cold path call failed; the hot path continues on its last table",
				zap.String("endpoint", c.cfg.Endpoint), zap.Int64("errors", n), zap.Error(err))
		}
		c.mu.Lock()
		c.ring = append(batches, c.ring...)
		c.trim()
		c.inflight = false
		c.attempts++
		c.failed = true
		c.mu.Unlock()
		c.idle.Broadcast()
		return
	}
	if len(resp.Table) > 0 {
		c.install(resp.Table)
	}
	var drain []drainGauge
	if len(resp.DrainExposition) > 0 {
		drain = parseDrainExposition(resp.DrainExposition)
	}
	c.mu.Lock()
	if drain != nil {
		c.drain, c.drainAt, c.drainNew = drain, batches[len(batches)-1].boundary, true
	}
	c.dropped -= dropped
	c.needBase = resp.NeedBase
	c.inflight = false
	c.attempts++
	c.failed = false
	if resp.NeedBase && len(c.ring) == 0 {
		// The cold path restarted and has no host table: send it now.
		c.ring = append(c.ring, coldBatch{boundary: batches[len(batches)-1].boundary})
		select {
		case c.wake <- struct{}{}:
		default:
		}
	}
	c.mu.Unlock()
	c.idle.Broadcast()
}

// install parses and installs a table published by the cold path.
func (c *coldClient) install(line []byte) {
	spec, err := corpus.ParseConfig(line)
	if err != nil {
		c.stats.rejected.Add(1)
		c.logger.Warn("plausibility: cold path table rejected", zap.Error(err))
		return
	}
	if err := c.eng.install(spec); err != nil {
		c.stats.rejected.Add(1)
		c.logger.Debug("plausibility: cold path table rejected", zap.Error(err))
		return
	}
	c.stats.tables.Add(1)
	cl := tableClusters(line)
	ids := map[uint64]bool{}
	for _, id := range cl {
		ids[id] = true
	}
	c.stats.clusters.Store(int64(len(cl)))
	c.stats.clusterIDs.Store(int64(len(ids)))
}

// tableClusters reads the optional clusters map of a table line (series id
// to template cluster id; cold-path.md, "Template clustering"). The core
// takes the map from the table itself; this is for the client's counters.
func tableClusters(line []byte) map[string]uint64 {
	var t struct {
		Clusters map[string]uint64 `json:"clusters"`
	}
	_ = json.Unmarshal(line, &t)
	return t.Clusters
}

// takeDrain returns the drain gauges of the last reply that carried them,
// once per reply, with the stream time of that reply.
func (c *coldClient) takeDrain() ([]drainGauge, int64) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if !c.drainNew {
		return nil, 0
	}
	c.drainNew = false
	return c.drain, c.drainAt
}

// install validates a table and swaps it in if it is newer than the one in
// force (core Filter.PublishSpec, section 2.3); rejections are counted by
// the core (rejected_tables).
func (e *engine) install(spec core.TableSpec) error {
	t, err := core.NewTable(spec)
	e.mu.Lock()
	defer e.mu.Unlock()
	if err != nil {
		_ = e.f.PublishSpec(spec) // counts the rejection
		return err
	}
	if err := e.f.Publish(t); err != nil {
		return err
	}
	e.table = t
	return nil
}
