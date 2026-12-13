package corpus

import (
	"math"
	"reflect"
	"testing"

	"github.com/adrianco/plausibility/go/core"
)

func TestAppendConfigRoundTrip(t *testing.T) {
	spec := core.DefaultTableSpec(7)
	spec.MaxSeries = 1 << 20
	spec.GlobalBudget = 5000
	spec.ColdEnabled = true
	spec.Default.Config.ExpectedIntervalNs = 5e9
	spec.Default.Config.Max = 1e300
	cls := spec.Default
	cls.Config.Kind = core.KindCounter
	cls.Config.Min = 0
	cls.Config.MaxStep = math.Inf(1)
	ser := spec.Default
	ser.Config.Min = -1.5e-9
	ser.ColdFlags = core.FlagZeroed
	ser.ColdValidUntilNs = 1_796_860_810_000_000_000
	spec.Classes = map[uint32]core.SeriesEntry{3: cls, 1<<31 | 5: cls}
	spec.Series = map[uint64]core.SeriesEntry{math.MaxUint64: ser, 42: spec.Default}
	line := AppendConfig(nil, &spec)
	got, err := ParseConfig(line)
	if err != nil {
		t.Fatalf("%v\n%s", err, line)
	}
	if !reflect.DeepEqual(got, spec) {
		t.Fatalf("round trip differs:\n got  %+v\n want %+v\n%s", got, spec, line)
	}
	if _, err := core.NewTable(got); err != nil {
		t.Fatal(err)
	}
}
