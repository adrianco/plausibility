package plausibilityprocessor

import (
	"bytes"
	"errors"
	"fmt"
	"math"
	"os"
	"regexp"
	"time"

	"github.com/adrianco/plausibility/go/core"
	"github.com/adrianco/plausibility/go/internal/corpus"
)

// SeriesConfig mirrors core.SeriesConfig in collector YAML. Every field is
// optional; unset fields inherit from the processor default (and the default
// inherits from hot-path.md section 2.3).
type SeriesConfig struct {
	// Kind is gauge, counter or delta. When unset it is inferred from the
	// OTLP type: gauges are gauge, cumulative sums counter, delta sums delta.
	Kind             string         `mapstructure:"kind"`
	Min              *float64       `mapstructure:"min"`
	Max              *float64       `mapstructure:"max"`
	MaxStep          *float64       `mapstructure:"max_step"`
	ExpectedInterval *time.Duration `mapstructure:"expected_interval"`
	StaleFactor      *uint32        `mapstructure:"stale_factor"`
	InfrequentFactor *uint32        `mapstructure:"infrequent_factor"`
	LagFloor         *time.Duration `mapstructure:"lag_floor"`
	LagFactor        *uint32        `mapstructure:"lag_factor"`
	FutureTolerance  *time.Duration `mapstructure:"future_tolerance"`
	Budget           *uint32        `mapstructure:"budget"`
	Window           *time.Duration `mapstructure:"window"`
	SampleKeep       *uint32        `mapstructure:"sample_keep"`
	Warmup           *uint32        `mapstructure:"warmup"`
}

// Rule assigns a configuration class to the series it matches (hot-path.md
// revision 6, configuration classes). Rules are tried in order; the first
// match wins.
type Rule struct {
	// Name matches the metric name exactly; NameRegex as an anchored regular
	// expression. At most one may be set; neither matches every metric.
	Name      string `mapstructure:"name"`
	NameRegex string `mapstructure:"name_regex"`
	// Attributes must all be present with these string values (data point
	// or resource attributes).
	Attributes map[string]string `mapstructure:"attributes"`
	// Config overrides the processor default for matching series.
	Config SeriesConfig `mapstructure:"config"`

	re *regexp.Regexp
}

// LogsConfig configures the logs pipeline: each log record's (resource,
// scope, severity, body template) is a series with value 1.
type LogsConfig struct {
	// Config overrides for log series. Log templates are sporadic, so the
	// default expected interval for logs is one hour.
	Config SeriesConfig `mapstructure:"config"`
	// EmitMissing emits a log record for a log template that stops arriving
	// (default false: such series are retired silently).
	EmitMissing bool `mapstructure:"emit_missing"`
}

// Config is the processor configuration.
type Config struct {
	// MaxSeries is the cardinality cap and the series capacity (ADR 7).
	MaxSeries uint64 `mapstructure:"max_series"`
	// GlobalBudget is the per-window sample budget across all series (0: off).
	GlobalBudget uint32 `mapstructure:"global_budget"`
	// TickInterval is how often staleness is checked without traffic.
	TickInterval time.Duration `mapstructure:"tick_interval"`
	// RetentionFactor retires a series not seen for RetentionFactor times
	// its staleness deadline (stale_factor x expected_interval). 0 disables.
	RetentionFactor uint32 `mapstructure:"retention_factor"`
	// UseArrivalAttribute takes the arrival time from the data point
	// attribute plausibility.arrival_unix_nano when present (deterministic
	// replay of simulator output); otherwise arrival is the processor clock.
	UseArrivalAttribute bool `mapstructure:"use_arrival_attribute"`
	// VerdictAttributes selects which verdict attributes (ADR 2) are written,
	// by short name: confidence, flags, action, suppressed, lag_ms, rung,
	// threshold_version. Empty means all seven. Behind a Prometheus exporter
	// every attribute becomes a label, so per-point values (lag_ms,
	// suppressed) multiply series; drop them there.
	VerdictAttributes []string `mapstructure:"verdict_attributes"`
	// RemoveAttributes are data point attributes removed from metric points
	// after they are judged: inputs that vary per point, such as
	// plausibility.seq and plausibility.arrival_unix_nano, which behind a
	// Prometheus exporter would make every point a new series.
	RemoveAttributes []string `mapstructure:"remove_attributes"`
	// StaleMarkers (default true): when a series goes MISSING, besides the
	// plausibility.missing gauge, emit a NoRecordedValue (staleness marker)
	// point on the original metric for each verdict-attribute combination
	// recently exported in place, with the same resource, scope, metric
	// name, type and point attributes, so that a pull exporter (Prometheus)
	// drops the series at once rather than after metric_expiration and
	// absent() fires promptly. Only in-place points are marked, not
	// synthesized run or summary points; see stale.go for the limits.
	StaleMarkers bool `mapstructure:"stale_markers"`
	// ThresholdTableFile, if set, is a threshold table in the formats.md
	// "config" line format (as published by the cold path, or the first line
	// of a simulator input.jsonl): its default and per-series entries are the
	// base, and Default and Metrics rules are applied on top. Its classes
	// apply to points carrying a plausibility.class attribute.
	ThresholdTableFile string `mapstructure:"threshold_table_file"`
	// Default overrides the section 2.3 defaults for all metric series.
	Default SeriesConfig `mapstructure:"default"`
	// Metrics are per-metric rules, each becoming a configuration class.
	Metrics []Rule `mapstructure:"metrics"`
	// Logs configures the logs pipeline.
	Logs LogsConfig `mapstructure:"logs"`
	// Cold configures the gRPC client to the cold path (ADR 8, cold.go).
	Cold ColdConfig `mapstructure:"cold"`
}

// ColdConfig configures the cold-path clients (one per pipeline, metrics and
// logs, to the same endpoint). Off unless Endpoint is set.
type ColdConfig struct {
	// Endpoint is the cold path's gRPC address (host:port of
	// plausibility-cold-grpc). Empty: no cold path (the default).
	Endpoint string `mapstructure:"endpoint"`
	// BatchInterval is the micro-batch length in stream time (default 1 s).
	BatchInterval time.Duration `mapstructure:"batch_interval"`
	// Timeout bounds each call (default 5 s).
	Timeout time.Duration `mapstructure:"timeout"`
	// RingBatches bounds the micro-batches kept while the cold path is
	// unreachable; the oldest is dropped and counted beyond it (default 64).
	RingBatches int `mapstructure:"ring_batches"`
	// Source names this hot path to the cold path (default the hostname).
	Source string `mapstructure:"source"`
}

func createDefaultConfig() *Config {
	return &Config{
		MaxSeries:       100_000,
		TickInterval:    time.Second,
		RetentionFactor: 10,
		StaleMarkers:    true,
	}
}

// Validate checks the configuration by building the threshold tables.
func (c *Config) Validate() error {
	if c.MaxSeries == 0 {
		return errors.New("max_series must be > 0")
	}
	if c.TickInterval <= 0 {
		return errors.New("tick_interval must be > 0")
	}
	for i := range c.Metrics {
		r := &c.Metrics[i]
		if r.Name != "" && r.NameRegex != "" {
			return fmt.Errorf("metrics[%d]: set name or name_regex, not both", i)
		}
		if r.NameRegex != "" {
			if _, err := regexp.Compile("^(?:" + r.NameRegex + ")$"); err != nil {
				return fmt.Errorf("metrics[%d]: %w", i, err)
			}
		}
	}
	if _, err := verdictMask(c.VerdictAttributes); err != nil {
		return err
	}
	if c.Cold.BatchInterval < 0 || c.Cold.Timeout < 0 || c.Cold.RingBatches < 0 {
		return errors.New("cold: batch_interval, timeout and ring_batches must be >= 0")
	}
	if _, err := c.metricsTable(); err != nil {
		return err
	}
	_, err := c.logsTable()
	return err
}

func (c *Config) compile() {
	for i := range c.Metrics {
		if r := &c.Metrics[i]; r.NameRegex != "" && r.re == nil {
			r.re = regexp.MustCompile("^(?:" + r.NameRegex + ")$")
		}
	}
}

func apply(dst *core.SeriesConfig, s *SeriesConfig) error {
	if s.Kind != "" {
		k, ok := core.ParseKind(s.Kind)
		if !ok {
			return fmt.Errorf("kind %q: want gauge, counter or delta", s.Kind)
		}
		dst.Kind = k
	}
	setF := func(d *float64, v *float64) {
		if v != nil {
			*d = *v
		}
	}
	setD := func(d *int64, v *time.Duration) {
		if v != nil {
			*d = int64(*v)
		}
	}
	setU := func(d *uint32, v *uint32) {
		if v != nil {
			*d = *v
		}
	}
	setF(&dst.Min, s.Min)
	setF(&dst.Max, s.Max)
	setF(&dst.MaxStep, s.MaxStep)
	setD(&dst.ExpectedIntervalNs, s.ExpectedInterval)
	setU(&dst.StaleFactor, s.StaleFactor)
	setU(&dst.InfrequentFactor, s.InfrequentFactor)
	setD(&dst.LagFloorNs, s.LagFloor)
	setU(&dst.LagFactor, s.LagFactor)
	setD(&dst.FutureToleranceNs, s.FutureTolerance)
	setU(&dst.Budget, s.Budget)
	setD(&dst.WindowNs, s.Window)
	setU(&dst.SampleKeep, s.SampleKeep)
	setU(&dst.Warmup, s.Warmup)
	return nil
}

// Class numbering for classes generated from rules: 1<<31 | rule<<2 | kind,
// where rule 0 means "no rule" and rule r+1 is Metrics[r], and kind is the
// OTLP-inferred kind (0 gauge, 1 counter, 2 delta). (no rule, gauge) is class
// 0, the table default. Classes below 1<<31 are left to the threshold table
// file and the plausibility.class attribute.
func classOf(rule int, k core.Kind) uint32 {
	if rule == 0 && k == core.KindGauge {
		return 0
	}
	return 1<<31 | uint32(rule)<<2 | uint32(k)
}

func (c *Config) metricsTable() (*core.Table, error) {
	spec, err := c.metricsSpec()
	if err != nil {
		return nil, err
	}
	return core.NewTable(spec)
}

// metricsSpec is the metrics table as a spec (also the host table sent to
// the cold path, cold.go).
func (c *Config) metricsSpec() (core.TableSpec, error) {
	spec := core.DefaultTableSpec(1)
	if c.ThresholdTableFile != "" {
		line, err := os.ReadFile(c.ThresholdTableFile)
		if err != nil {
			return spec, err
		}
		if i := bytes.IndexByte(line, '\n'); i >= 0 {
			line = line[:i] // first line: an input.jsonl may be given directly
		}
		if spec, err = corpus.ParseConfig(line); err != nil {
			return spec, fmt.Errorf("threshold_table_file: %w", err)
		}
	}
	spec.MaxSeries = c.MaxSeries
	if c.GlobalBudget != 0 {
		spec.GlobalBudget = c.GlobalBudget
	} else if c.ThresholdTableFile == "" {
		spec.GlobalBudget = math.MaxUint32
	}

	if err := apply(&spec.Default.Config, &c.Default); err != nil {
		return spec, fmt.Errorf("default: %w", err)
	}
	if spec.Classes == nil {
		spec.Classes = map[uint32]core.SeriesEntry{}
	}
	for rule := 0; rule <= len(c.Metrics); rule++ {
		for _, k := range []core.Kind{core.KindGauge, core.KindCounter, core.KindDelta} {
			e := spec.Default
			if c.Default.Kind == "" {
				e.Config.Kind = k
			}
			if rule > 0 {
				if err := apply(&e.Config, &c.Metrics[rule-1].Config); err != nil {
					return spec, fmt.Errorf("metrics[%d]: %w", rule-1, err)
				}
			}
			if cl := classOf(rule, k); cl != 0 {
				spec.Classes[cl] = e
			}
		}
	}
	return spec, nil
}

func (c *Config) logsTable() (*core.Table, error) {
	spec, err := c.logsSpec()
	if err != nil {
		return nil, err
	}
	return core.NewTable(spec)
}

// logsSpec is the logs table as a spec (also the host table the logs
// pipeline sends to the cold path, cold.go).
func (c *Config) logsSpec() (core.TableSpec, error) {
	spec := core.DefaultTableSpec(1)
	spec.MaxSeries = c.MaxSeries
	spec.Default.Config.Kind = core.KindDelta
	spec.Default.Config.ExpectedIntervalNs = int64(time.Hour)
	if err := apply(&spec.Default.Config, &c.Logs.Config); err != nil {
		return spec, fmt.Errorf("logs: %w", err)
	}
	return spec, nil
}

var verdictAttrNames = [...]string{"confidence", "flags", "action", "suppressed", "lag_ms", "rung", "threshold_version"}

// verdictMask maps verdict attribute names to a bit mask (all if empty).
func verdictMask(names []string) (uint8, error) {
	if len(names) == 0 {
		return 0x7f, nil
	}
	var m uint8
	for _, n := range names {
		found := false
		for i, v := range verdictAttrNames {
			if n == v || n == "plausibility."+v {
				m |= 1 << i
				found = true
			}
		}
		if !found {
			return 0, fmt.Errorf("verdict_attributes: unknown %q", n)
		}
	}
	return m, nil
}
