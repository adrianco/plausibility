package plausibilityprocessor

import (
	"testing"

	"github.com/adrianco/plausibility/go/core"
)

// Telemetry counts samples as the scorer does: a record stands for
// 1 + suppressed samples under each of its flags; a Missing record for one.
func TestCountFlaggedSamples(t *testing.T) {
	e := &engine{}
	e.count(&core.Record{Kind: core.RecordSample, Verdict: core.Verdict{Flags: core.FlagOverflow | core.FlagCorrupt, Action: core.ActionAnnotate}})
	e.count(&core.Record{Kind: core.RecordRun, Verdict: core.Verdict{Flags: core.FlagOverflow | core.FlagSummarised, Suppressed: 9, Action: core.ActionDedup}})
	e.count(&core.Record{Kind: core.RecordMissing, Verdict: core.Verdict{Flags: core.FlagMissing, Action: core.ActionMissing}})
	e.count(&core.Record{Kind: core.RecordSample, Verdict: core.Verdict{Action: core.ActionPass}})
	c := e.counts
	if c.samples != 12 || c.flagged[2] != 11 || c.flagged[3] != 1 || c.flagged[0] != 1 || c.flagged[11] != 10 {
		t.Fatalf("%+v", c)
	}
	if c.actions[core.ActionPass] != 1 || c.actions[core.ActionDedup] != 1 || c.actions[core.ActionMissing] != 1 {
		t.Fatalf("%+v", c.actions)
	}
}
