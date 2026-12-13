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
  eventNs : Int64
  arrivalNs : Int64
  seq : UInt64
  value : V
  /-- counter epoch (OTLP start time); `0` means absent (revision 6) -/
  startNs : Int64 := 0
  /-- configuration class chosen by the host; `0` means the default (revision 6) -/
  cls : Nat := 0
  deriving Inhabited

inductive Kind | gauge | counter | delta
  deriving Repr, DecidableEq, Inhabited

/-- Section 2.3, resolved for one series (per-series fields merged over the default). -/
structure SeriesConfig where
  kind : Kind
  min : V
  max : V
  maxStep : V
  expectedIntervalNs : Int64
  staleFactor : Nat
  infrequentFactor : Nat
  lagFloorNs : Int64
  lagFactor : Nat
  futureToleranceNs : Int64
  budget : Nat
  windowNs : Int64
  sampleKeep : Nat
  warmup : Nat
  /-- Cold-path flags (section 8), `0` when absent. -/
  coldFlags : Flags
  /-- `i64::MIN` when absent. -/
  coldValidUntilNs : Int64
  deriving Inhabited

/-- The threshold table. -/
structure Config where
  version : Nat
  maxSeries : Nat
  globalBudget : Nat
  coldEnabled : Bool
  default : SeriesConfig V
  overrides : Std.HashMap UInt64 (SeriesConfig V)
  /-- class entries (revision 6), resolved over the default -/
  classes : Std.HashMap Nat (SeriesConfig V) := {}
  /-- template clusters (revision 7, section 2.2b): series id to cluster id (a `u32`) -/
  clusters : Std.HashMap UInt64 Nat := {}

variable {V}

/-- The per-series entry, else the default: used for cold-path flags, which are per series. -/
def Config.lookup (c : Config V) (s : UInt64) : SeriesConfig V :=
  c.overrides.getD s c.default

/-- Section 2.3 (revision 6): the per-series entry, else the class entry, else the default. -/
def Config.resolve (c : Config V) (s : UInt64) (cls : Nat) : SeriesConfig V :=
  match c.overrides[s]? with
  | some sc => sc
  | none => c.classes.getD cls c.default

/-- Section 2.2b (revision 7): the representative of series `s` in this table, the smallest
series id mapped to the same cluster as `s`; a series the table does not map is its own
representative. -/
def Config.rep (c : Config V) (s : UInt64) : UInt64 :=
  match c.clusters[s]? with
  | none => s
  | some k => c.clusters.fold (init := s) fun acc t k' => if k' == k && t < acc then t else acc

/-- The sample as processed (revision 7): keyed by its effective series id, the representative
of its own id. Every other field is as received. -/
def Sample.keyed (smp : Sample V) (c : Config V) : Sample V :=
  { smp with series := c.rep smp.series }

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
  firstNs : Int64
  lastNs : Int64
  flags : Flags
  lagMs : Nat
  /-- the rung it was built at -/
  rung : Rung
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
  firstNs : Int64
  lastNs : Int64
  sketch : Sketch
  flags : Flags
  lagMs : Nat
  /-- the rung it was built at -/
  rung : Rung
  /-- newest first -/
  members : List (Member V)

inductive Pending (V : Type)
  | none
  | run (r : Run V)
  | summary (s : Summary V)

/-- Per-series state, section 3. -/
structure SeriesState (V : Type) where
  count : Nat
  lastEventNs : Int64
  lastArrivalNs : Int64
  lastSeq : UInt64
  /-- last counter epoch (revision 6) -/
  lastStartNs : Int64
  lastValue : V
  hasValue : Bool
  intervalEwmaNs : Int64
  lagEwmaNs : Int64
  deadlineNs : Int64
  missingReported : Bool
  windowStartNs : Int64
  windowCount : Nat
  prevWindowCount : Nat
  rung : Rung
  pending : Pending V
  sampleCounter : Nat
  /-- A `u32` that never saturates: proved `≤ U32_MAX` (`SeriesOK`, revision 4). -/
  heldSuppressed : Nat
  heldFlags : Flags
  heldValue : V
  heldFirstNs : Int64
  heldLastNs : Int64
  heldLagMs : Nat
  /-- Ghost: the dropped samples not yet accounted for, newest first. -/
  heldMembers : List (Member V)

/-- Order on staleness index entries: ascending `(deadline_ns, series)`. -/
def cmpDeadline (a b : Int64 × UInt64) : Ordering :=
  match compare a.1 b.1 with
  | .eq => compare a.2 b.2
  | o => o

abbrev DeadlineIndex := Std.TreeSet (Int64 × UInt64) cmpDeadline

/-- Global state, section 3. -/
structure State (V : Type) where
  now : Int64
  table : Std.HashMap UInt64 (SeriesState V)
  overflowSeries : Nat
  /-- false until the first counted sample starts the global window -/
  globalStarted : Bool
  globalWindowStartNs : Int64
  globalWindowCount : Nat
  /-- later tables rejected as invalid or not newer (section 2.3) -/
  rejectedTables : Nat
  /-- Acceleration index of `(deadline_ns, series)` for series not yet reported missing. -/
  index : DeadlineIndex
  /-- When true, staleness is computed by the reference definition (scan and sort the table)
  instead of the index; both must agree, which the test script checks. -/
  referenceStaleness : Bool

def State.init (referenceStaleness : Bool := false) : State V where
  now := Int64.minValue
  table := {}
  overflowSeries := 0
  globalStarted := false
  globalWindowStartNs := 0
  globalWindowCount := 0
  rejectedTables := 0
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
  /-- `members` (ghost): this sample and the dropped samples it accounts for -/
  | sample (s : Sample V) (members : List (Member V))
  | run (r : Run V)
  | summary (s : Summary V)
  | missing (series : UInt64) (deadlineNs : Int64)

structure Record (V : Type) where
  body : Body V
  verdict : Verdict

def Record.series : Record V → UInt64
  | ⟨.sample s _, _⟩ => s.series
  | ⟨.run r, _⟩ => r.series
  | ⟨.summary s, _⟩ => s.series
  | ⟨.missing s _, _⟩ => s

/-- Input events (formats.md). -/
inductive Event (V : Type)
  | config (c : Config V)
  | sample (s : Sample V)
  | tick (nowNs : Int64)
  | flush
  /-- revision 6: the host retires a series -/
  | retire (series : UInt64)

end Plausibility
