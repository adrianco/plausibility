// Package plausibilityprocessor is an OpenTelemetry Collector processor that
// runs the plausibility filter's hot path (github.com/adrianco/plausibility/go/core)
// on metrics and logs, attaching verdicts as attributes (ADR 2) and reducing
// output under load with the spike ladder (ADR 6) while keeping every
// sample accounted for.
//
// Mapping (metrics). Every gauge and sum NumberDataPoint is a Sample:
//   - series: the plausibility.series_id attribute if present, else FNV-1a 64
//     of the metric name and the data point and resource attributes sorted
//     by (key, value), excluding seq and plausibility.* (identical to the
//     simulator's hash.rs series_id);
//   - event_ns: the point's timestamp; arrival_ns: the processor clock
//     (injectable), or plausibility.arrival_unix_nano when
//     use_arrival_attribute is set, in which case a batch is processed in
//     arrival order (exact replay of recorded traffic);
//   - seq: plausibility.seq or seq; start_ns: StartTimestamp of cumulative
//     sums (counter epochs, revision 6); class: plausibility.class if
//     present, else the first matching metrics rule, combined with the kind
//     inferred from the OTLP type (gauge, cumulative monotonic sum = counter,
//     delta sum = delta).
//
// Histograms, exponential histograms and summaries pass through unjudged.
//
// Output. A point that passes (or is kept at the sample rung) stays in place
// with the verdict attributes. Points folded into a run, summary or held run
// are removed and come back as one point when the record is flushed: a run
// or held run is a point on the original metric with the run's value and
// plausibility.count; a summary is a point on the original metric with
// value = last plus a point on the OTLP Summary metric plausibility.summary
// (attribute metric.name; count, sum and quantiles 0, 0.5, 0.9, 0.99, 1
// estimated from the sketch). A Missing record is a gauge
// plausibility.missing = 1 with the series' attributes and metric.name.
// Records produced between batches (staleness fired by the ticker,
// shutdown flush) are sent downstream by the processor itself.
//
// Retire (revision 6). A series is retired when a staleness marker arrives
// for it (a point with the NoRecordedValue flag, as the Prometheus receiver
// emits when a target disappears), or when it has not been seen for
// retention_factor x its staleness deadline (default 10x). Retiring flushes
// its pending records and frees its slot without a Missing record. Retiring
// by timeout waits until the series' Missing record has been reported (a
// backstop retires it at twice the retention if it never is), and the
// processor remembers it (up to max_series ids), so that if it returns its
// first sample still carries MISSING, as in the reference, which never
// retires. A series retired by a staleness marker comes back as new.
//
// Cold path (ADR 8). With cold.endpoint set, the metrics and logs
// processors each send their output records in 1 s micro-batches of stream
// time to the cold path over gRPC (plausibility-cold-grpc,
// proto/plausibility/cold/v1/cold.proto) and install the threshold tables
// it publishes; see cold.go. The metrics processor appends the cold path's
// drain gauges to its output (drain.go); the logs processor declares its
// series and templates, so tables carry template clusters. Off by default.
// If the cold path is down the hot path runs on its last table.
//
// Failure (ADR 7). A panic in the core is recovered: the point is passed
// with UNCHECKED and the filter state is reset. Beyond max_series, new
// series pass with UNCHECKED and are counted in overflow_series.
//
// Logs. Each log record's (resource, scope, severity, body template) is a
// series with value 1 (see Template); repeated lines collapse into runs.
package plausibilityprocessor

import (
	"context"

	"go.opentelemetry.io/collector/component"
	"go.opentelemetry.io/collector/consumer"
	"go.opentelemetry.io/collector/processor"
	"go.opentelemetry.io/collector/processor/processorhelper"
)

// TypeStr is the component type.
const TypeStr = "plausibility"

var componentType = component.MustNewType(TypeStr)

const stability = component.StabilityLevelDevelopment

// NewFactory returns the processor factory.
func NewFactory() processor.Factory { return newFactory(nil) }

// newFactory allows tests to inject a clock.
func newFactory(clock Clock) processor.Factory {
	return processor.NewFactory(componentType,
		func() component.Config { return createDefaultConfig() },
		processor.WithMetrics(func(ctx context.Context, set processor.Settings, cfg component.Config, next consumer.Metrics) (processor.Metrics, error) {
			tel, err := newTelemetry(set.TelemetrySettings.MeterProvider)
			if err != nil {
				return nil, err
			}
			p, err := newMetricsProcessor(cfg.(*Config), set.Logger, clock, tel, next)
			if err != nil {
				return nil, err
			}
			return processorhelper.NewMetrics(ctx, set, cfg, next, p.processMetrics,
				processorhelper.WithCapabilities(consumer.Capabilities{MutatesData: true}),
				processorhelper.WithStart(p.start), processorhelper.WithShutdown(p.shutdown))
		}, stability),
		processor.WithLogs(func(ctx context.Context, set processor.Settings, cfg component.Config, next consumer.Logs) (processor.Logs, error) {
			tel, err := newTelemetry(set.TelemetrySettings.MeterProvider)
			if err != nil {
				return nil, err
			}
			p, err := newLogsProcessor(cfg.(*Config), set.Logger, clock, tel, next)
			if err != nil {
				return nil, err
			}
			return processorhelper.NewLogs(ctx, set, cfg, next, p.processLogs,
				processorhelper.WithCapabilities(consumer.Capabilities{MutatesData: true}),
				processorhelper.WithStart(p.start), processorhelper.WithShutdown(p.shutdown))
		}, stability),
	)
}
