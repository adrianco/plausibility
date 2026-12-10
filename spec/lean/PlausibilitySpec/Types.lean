import Std.Data.HashMap
import Std.Data.TreeSet
import PlausibilitySpec.Arith
import PlausibilitySpec.Value
import PlausibilitySpec.Flags
import PlausibilitySpec.Sketch
/-!
# Inputs, configuration, state and outputs (hot-path.md sections 2 to 4)
-/
namespace Plausibility

variable (V : Type)

/-- Section 2.1. -/
structure Sample where
  series : UInt64
  eventNs : Int
  arrivalNs : Int
  seq : UInt64
  value : V
  deriving Inhabited

inductive Kind | gauge | counter | delta
  deriving Repr, DecidableEq, Inhabited

/-- Section 2.3, resolved for one series (per-series fields merged over the default). -/
structure SeriesConfig where
  kind : Kind
  min : V
  max : V
  maxStep : V
  expectedIntervalNs : Int
  staleFactor : Nat
  infrequentFactor : Nat
  lagFloorNs : Int
  lagFactor : Nat
  futureToleranceNs : Int
  budget : Nat
  windowNs : Int
  sampleKeep : Nat
  warmup : Nat
  /-- Cold-path flags (section 8), `0` when absent. -/
  coldFlags : Flags
  /-- `i64::MIN` when absent. -/
  coldValidUntilNs : Int
  deriving Inhabited

/-- The threshold table. -/
structure Config where
  version : Nat
  maxSeries : Nat
  globalBudget : Nat
  coldEnabled : Bool
  default : SeriesConfig V
  overrides : Std.HashMap UInt64 (SeriesConfig V)

variable {V}

def Config.lookup (c : Config V) (s : UInt64) : SeriesConfig V :=
  c.overrides.getD s c.default

/-- A sample folded into a run or summary, with the hot flags computed for it. This is a
ghost list used only by the proofs of section 10 properties 5 and 6; it is never output and
is bounded by the samples of one window. -/
structure Member (V : Type) where
  sample : Sample V
  flags : Flags

structure Run (V : Type) where
  series : UInt64
  value : V
  count : Nat
  firstNs : Int
  lastNs : Int
  flags : Flags
  lagMs : Nat
  /-- newest first -/
  members : List (Member V)

structure Summary (V : Type) where
  series : UInt64
  count : Nat
  sum : V
  /-- NaN until a non-NaN value is added -/
  min : V
  max : V
  last : V
  firstNs : Int
  lastNs : Int
  sketch : Sketch
  flags : Flags
  lagMs : Nat
  /-- newest first -/
  members : List (Member V)

inductive Pending (V : Type)
  | none
  | run (r : Run V)
  | summary (s : Summary V)

/-- Per-series state, section 3. -/
structure SeriesState (V : Type) where
  count : Nat
  lastEventNs : Int
  lastArrivalNs : Int
  lastSeq : UInt64
  lastValue : V
  hasValue : Bool
  intervalEwmaNs : Int
  lagEwmaNs : Int
  deadlineNs : Int
  missingReported : Bool
  windowStartNs : Int
  windowCount : Nat
  prevWindowCount : Nat
  rung : Rung
  pending : Pending V
  sampleCounter : Nat
  /-- Modelled unbounded; the spec's `u32` saturates only after 2^32-1 dropped samples. -/
  heldSuppressed : Nat

/-- Order on staleness index entries: ascending `(deadline_ns, series)`. -/
def cmpDeadline (a b : Int × UInt64) : Ordering :=
  match compare a.1 b.1 with
  | .eq => compare a.2 b.2
  | o => o

abbrev DeadlineIndex := Std.TreeSet (Int × UInt64) cmpDeadline

/-- Global state, section 3. -/
structure State (V : Type) where
  now : Int
  table : Std.HashMap UInt64 (SeriesState V)
  overflowSeries : Nat
  globalWindowStartNs : Int
  globalWindowCount : Nat
  /-- Acceleration index of `(deadline_ns, series)` for series not yet reported missing. -/
  index : DeadlineIndex
  /-- When true, staleness is computed by the reference definition (scan and sort the table)
  instead of the index; both must agree, which the test script checks. -/
  referenceStaleness : Bool

def State.init (referenceStaleness : Bool := false) : State V where
  now := I64_MIN
  table := {}
  overflowSeries := 0
  globalWindowStartNs := I64_MIN
  globalWindowCount := 0
  index := {}
  referenceStaleness

/-- Section 8. `suppressed` is unbounded here and clamped to `u32` when serialised. -/
structure Verdict where
  confidence : Nat
  action : Action
  flags : Flags
  suppressed : Nat
  lagMs : Nat
  rung : Rung
  thresholdVersion : Nat

inductive Body (V : Type)
  | sample (s : Sample V)
  | run (r : Run V)
  | summary (s : Summary V)
  | missing (series : UInt64) (deadlineNs : Int)

structure Record (V : Type) where
  body : Body V
  verdict : Verdict

def Record.series : Record V → UInt64
  | ⟨.sample s, _⟩ => s.series
  | ⟨.run r, _⟩ => r.series
  | ⟨.summary s, _⟩ => s.series
  | ⟨.missing s _, _⟩ => s

/-- Input events (formats.md). -/
inductive Event (V : Type)
  | config (c : Config V)
  | sample (s : Sample V)
  | tick (nowNs : Int)
  | flush

end Plausibility
