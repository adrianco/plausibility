// Package plausibilityprocessor is an OpenTelemetry Collector processor that
// runs the plausibility filter's hot path (github.com/adrianco/plausibility/go/core)
// on metrics and logs, attaching verdicts as attributes (ADR 2) and reducing
// output under load with the spike ladder (ADR 6) while keeping every
// sample accounted for.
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
