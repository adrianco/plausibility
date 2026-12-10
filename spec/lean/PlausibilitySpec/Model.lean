import PlausibilitySpec.Types
/-!
# The hot-path state machine (hot-path.md sections 5 to 8)

`observe`, `tick` and `flush` are pure functions `Config → State → input → State × List Record`.
Section references are to `docs/spec/hot-path.md`.
-/
namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

/-! ## Verdicts and records (section 8) -/

/-- Cold-path flags OR-ed into every verdict for the series while `now < cold_valid_until_ns`;
`UNCHECKED` when the cold path is enabled and its results have expired. -/
def coldPart (cfg : Config V) (sc : SeriesConfig V) (now : Int) : Flags :=
  bitIf (decide (now < sc.coldValidUntilNs)) (sc.coldFlags &&& Flag.COLD_MASK) |||
  bitIf (cfg.coldEnabled && decide (now ≥ sc.coldValidUntilNs)) Flag.UNCHECKED

def mkVerdict (cfg : Config V) (flags : Flags) (action : Action) (suppressed lag : Nat)
    (rung : Rung) : Verdict :=
  { confidence := confidence flags, action, flags, suppressed, lagMs := lag, rung,
    thresholdVersion := cfg.version }

def runRecord (cfg : Config V) (now : Int) (rung : Rung) (r : Run V) : Record V :=
  ⟨.run r, mkVerdict cfg (r.flags ||| coldPart cfg (cfg.lookup r.series) now) .dedup
    (r.count - 1) r.lagMs rung⟩

def summaryRecord (cfg : Config V) (now : Int) (rung : Rung) (s : Summary V) : Record V :=
  ⟨.summary s, mkVerdict cfg (s.flags ||| coldPart cfg (cfg.lookup s.series) now) .summarise
    (s.count - 1) s.lagMs rung⟩

/-- `lag_ms` of a record not derived from a sample is 0 (see README, ambiguity A6). -/
def missingRecord (cfg : Config V) (now : Int) (series : UInt64) (deadline : Int)
    (rung : Rung) : Record V :=
  ⟨.missing series deadline,
    mkVerdict cfg (Flag.MISSING ||| coldPart cfg (cfg.lookup series) now) .missing 0 0 rung⟩

/-- A `Sample` record at rung pass (`kept = false`) or sample (`kept = true`). -/
def sampleRecord (cfg : Config V) (sc : SeriesConfig V) (now : Int) (smp : Sample V)
    (flags : Flags) (kept : Bool) (suppressed lag : Nat) (rung : Rung) : Record V :=
  let f := flags ||| coldPart cfg sc now
  let action := if kept then Action.sample
    else if hasFlag f Flag.HAZARDS then Action.annotate else Action.pass
  ⟨.sample smp, mkVerdict cfg f action suppressed lag rung⟩

/-- Section 5 step 2: a new series beyond the cardinality cap. -/
def uncheckedRecord (cfg : Config V) (smp : Sample V) (lag : Nat) : Record V :=
  ⟨.sample smp, mkVerdict cfg Flag.UNCHECKED .pass 0 lag .pass⟩

/-- Section 7.5: the `Run` emitted by `flush()` for samples held at the sample rung. -/
def heldRunRecord (cfg : Config V) (now : Int) (s : UInt64) (ss : SeriesState V) : Record V :=
  let r : Run V := { series := s, value := ss.lastValue, count := ss.heldSuppressed,
                     firstNs := ss.lastArrivalNs, lastNs := ss.lastArrivalNs,
                     flags := Flag.SUMMARISED, lagMs := 0, members := [] }
  ⟨.run r, mkVerdict cfg (Flag.SUMMARISED ||| coldPart cfg (cfg.lookup s) now) .sample
    (r.count - 1) 0 ss.rung⟩

/-! ## Flush of a pending record (section 7.5) -/

def flushPending (cfg : Config V) (now : Int) (ss : SeriesState V) :
    SeriesState V × List (Record V) :=
  match ss.pending with
  | .none => (ss, [])
  | .run r => ({ ss with pending := .none }, [runRecord cfg now ss.rung r])
  | .summary s => ({ ss with pending := .none }, [summaryRecord cfg now ss.rung s])

/-! ## Iterating over a list of series -/

/-- Apply `f` to each series in order, concatenating outputs. -/
def forEachSeries (f : State V → UInt64 → State V × List (Record V)) :
    State V → List UInt64 → State V × List (Record V)
  | st, [] => (st, [])
  | st, s :: rest =>
    let r1 := f st s
    let r2 := forEachSeries f r1.1 rest
    (r2.1, r1.2 ++ r2.2)

/-! ## Missing updates (section 6.1) -/

/-- Fire staleness for one series: flush its pending record, then emit `Missing`. -/
def fireOne (cfg : Config V) (st : State V) (s : UInt64) : State V × List (Record V) :=
  match st.table[s]? with
  | none => (st, [])
  | some ss =>
    if decide (ss.deadlineNs ≤ st.now) && !ss.missingReported then
      let r := flushPending cfg st.now ss
      let ss2 := { r.1 with missingReported := true }
      let table := st.table
      let st := { st with table := (∅ : Std.HashMap UInt64 (SeriesState V)) }
      ({ st with table := table.insert s ss2 },
        r.2 ++ [missingRecord cfg st.now s ss.deadlineNs ss2.rung])
    else (st, [])

/-- Reference definition of the series due to fire: every series with `deadline_ns <= now`
and `missing_reported` false, in ascending `(deadline_ns, series)` order. -/
def refDue (st : State V) : List UInt64 :=
  let due := st.table.fold (init := []) fun acc s ss =>
    if decide (ss.deadlineNs ≤ st.now) && !ss.missingReported then (ss.deadlineNs, s) :: acc
    else acc
  (due.mergeSort (fun a b => cmpDeadline a b != .gt)).map (·.2)

/-- Pop index entries with `deadline <= now` in ascending order (the timer-wheel stand-in). -/
def collectDue (now : Int) : Nat → DeadlineIndex → List (Int × UInt64) →
    DeadlineIndex × List (Int × UInt64)
  | 0, idx, acc => (idx, acc.reverse)
  | n + 1, idx, acc =>
    match idx.min? with
    | some e => if decide (e.1 ≤ now) then collectDue now n (idx.erase e) (e :: acc)
                else (idx, acc.reverse)
    | none => (idx, acc.reverse)

def fireStaleness (cfg : Config V) (st : State V) : State V × List (Record V) :=
  if st.referenceStaleness then forEachSeries (fireOne cfg) st (refDue st)
  else
    let r := collectDue st.now st.index.size st.index []
    forEachSeries (fireOne cfg) { st with index := r.1 } (r.2.map (·.2))

/-! ## Spike ladder windows and rungs (section 7.1, 7.2) -/

def target (budget c : Nat) : Rung :=
  if c ≤ budget then .pass
  else if c ≤ 4 * budget then .dedup
  else if c ≤ 16 * budget then .summarise
  else .sample

/-- Window roll: if a window has ended, roll it, re-choose the rung, flush the pending record. -/
def rollWindow (cfg : Config V) (sc : SeriesConfig V) (now arr : Int) (ss : SeriesState V) :
    SeriesState V × List (Record V) :=
  if decide (arr ≥ satAdd ss.windowStartNs sc.windowNs) then
    -- exactly one window elapsed: start + w <= arr < start + 2w
    let prev := if decide (arr < satAdd ss.windowStartNs (satMul 2 sc.windowNs))
      then ss.windowCount else 0
    let ss1 := { ss with prevWindowCount := prev, windowCount := 0,
                         windowStartNs := floorTo arr sc.windowNs,
                         rung := Rung.max (target sc.budget prev) ss.rung.down }
    flushPending cfg now ss1
  else (ss, [])

/-- Escalation within a window: flush the old rung's pending record, then raise the rung. -/
def escalate (cfg : Config V) (sc : SeriesConfig V) (now : Int) (ss : SeriesState V) :
    SeriesState V × List (Record V) :=
  let t := target sc.budget ss.windowCount
  if t.toNat > ss.rung.toNat then
    let r := flushPending cfg now ss
    ({ r.1 with rung := t }, r.2)
  else (ss, [])

/-- The global window, rolled the same way with the default `window_ns`. -/
def rollGlobal (cfg : Config V) (st : State V) : State V :=
  let w := cfg.default.windowNs
  let st := if decide (st.now ≥ satAdd st.globalWindowStartNs w)
    then { st with globalWindowStartNs := floorTo st.now w, globalWindowCount := 0 } else st
  { st with globalWindowCount := satU32 (st.globalWindowCount + 1) }

/-! ## Checks (sections 6.2 to 6.7) -/

def outOfOrderB (pre : SeriesState V) (smp : Sample V) : Bool :=
  (smp.seq != 0 && pre.lastSeq != 0 && decide (smp.seq ≤ pre.lastSeq)) ||
  decide (smp.eventNs < pre.lastEventNs) ||
  (decide (smp.eventNs = pre.lastEventNs) && bitsEq smp.value pre.lastValue)

/-- Section 6.2 (revision 2: the counter-decrease rule applies only when not out of order). -/
def overflowB (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) : Bool :=
  let v := smp.value
  (!isNaN v && lt sc.max v) ||
  (isPosInf v && isFinite sc.max) ||
  (isNegInf v && isFinite sc.min) ||
  (sc.kind == .counter && pre.hasValue && lt v pre.lastValue && !outOfOrderB pre smp) ||
  (sc.kind == .counter && lt v zero)

/-- The future-timestamp condition of 6.3. -/
def futureB (sc : SeriesConfig V) (smp : Sample V) (arr : Int) : Bool :=
  decide (smp.eventNs > satAdd arr sc.futureToleranceNs)

def corruptB (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) (arr : Int) : Bool :=
  isNaN smp.value ||
  (lt smp.value sc.min && sc.kind != .counter) ||
  (sc.kind == .gauge && pre.hasValue && isFinite pre.lastValue && isFinite smp.value &&
    lt sc.maxStep (ValueOps.abs (ValueOps.sub smp.value pre.lastValue))) ||
  futureB sc smp arr

def tooRapidB (cfg : Config V) (sc : SeriesConfig V) (wc gc : Nat) : Bool :=
  decide (wc > sc.budget) || decide (gc > cfg.globalBudget)

def delayedB (sc : SeriesConfig V) (pre : SeriesState V) (lag : Int) : Bool :=
  decide (pre.count ≥ sc.warmup) &&
  decide (lag > max sc.lagFloorNs (satMul sc.lagFactor pre.lagEwmaNs))

/-- `interval_ewma_ns` after section 6.8 step 1 (revision 2: a gap already reported missing is
not fed into the estimate). -/
def intervalAfter (pre : SeriesState V) (arr : Int) : Int :=
  if pre.count > 0 && !pre.missingReported then ewma pre.intervalEwmaNs (satSub arr pre.lastArrivalNs) EWMA_SHIFT
  else pre.intervalEwmaNs

/-- `count` after section 6.8 step 5 (`u64`, saturating). -/
def countAfter (pre : SeriesState V) : Nat := satU64 (pre.count + 1)

/-- Section 6.6, with the updated EWMA and (6.5a) the pre-sample count. -/
def infrequentB (sc : SeriesConfig V) (pre : SeriesState V) (arr : Int) : Bool :=
  decide (pre.count ≥ sc.warmup) &&
  decide (intervalAfter pre arr > satMul sc.infrequentFactor sc.expectedIntervalNs)

def mkFlags (missing overflow corrupt ooo rapid infrequent delayed : Bool) : Flags :=
  bitIf missing Flag.MISSING ||| bitIf overflow Flag.OVERFLOW ||| bitIf corrupt Flag.CORRUPT |||
  bitIf ooo Flag.OUT_OF_ORDER ||| bitIf rapid Flag.TOO_RAPID |||
  bitIf infrequent Flag.INFREQUENT ||| bitIf delayed Flag.DELAYED

/-- The hot-path flags of a sample, computed against the series state `pre` before the
sample, with window counts `wc` (series) and `gc` (global) after the roll and increment. -/
def hotFlags (cfg : Config V) (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V)
    (arr : Int) (wc gc : Nat) : Flags :=
  mkFlags pre.missingReported (overflowB sc pre smp) (corruptB sc pre smp arr)
    (outOfOrderB pre smp) (tooRapidB cfg sc wc gc) (infrequentB sc pre arr)
    (delayedB sc pre (satSub arr smp.eventNs))

/-! ## State update (section 6.8, revision 2) -/

def updateState (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) (arr : Int)
    (delayed ooo : Bool) : SeriesState V :=
  let lag := satSub arr smp.eventNs
  { pre with
    intervalEwmaNs := intervalAfter pre arr
    lagEwmaNs := if delayed then pre.lagEwmaNs else ewma pre.lagEwmaNs (max lag 0) EWMA_SHIFT
    lastEventNs := if ooo || futureB sc smp arr then pre.lastEventNs else smp.eventNs
    lastSeq := if !ooo && smp.seq != 0 then smp.seq else pre.lastSeq
    lastValue := if isNaN smp.value || ooo then pre.lastValue else smp.value
    hasValue := if isNaN smp.value || ooo then pre.hasValue else true
    lastArrivalNs := arr
    count := countAfter pre
    deadlineNs := satAdd arr (satMul sc.staleFactor sc.expectedIntervalNs)
    missingReported := false }

/-! ## Records per rung (section 7.3) -/

def Run.start (smp : Sample V) (arr : Int) (flags : Flags) (lag : Nat) : Run V :=
  { series := smp.series, value := smp.value, count := 1, firstNs := arr, lastNs := arr,
    flags := flags ||| Flag.SUMMARISED, lagMs := lag, members := [⟨smp, flags⟩] }

def Run.extend (r : Run V) (smp : Sample V) (arr : Int) (flags : Flags) (lag : Nat) : Run V :=
  { r with count := r.count + 1, lastNs := arr, flags := r.flags ||| flags, lagMs := lag,
           members := ⟨smp, flags⟩ :: r.members }

def Summary.empty (series : UInt64) (arr : Int) : Summary V :=
  { series, count := 0, sum := zero, min := nan, max := nan, last := nan,
    firstNs := arr, lastNs := arr, sketch := {}, flags := Flag.SUMMARISED, lagMs := 0,
    members := [] }

def Summary.add (s : Summary V) (smp : Sample V) (arr : Int) (flags : Flags) (lag : Nat) :
    Summary V :=
  let v := smp.value
  { s with
    count := s.count + 1
    sum := if isNaN v then s.sum else ValueOps.add s.sum v
    min := if isNaN v then s.min else if isNaN s.min || lt v s.min then v else s.min
    max := if isNaN v then s.max else if isNaN s.max || lt s.max v then v else s.max
    last := v, lastNs := arr, sketch := s.sketch.insert v, flags := s.flags ||| flags,
    lagMs := lag, members := ⟨smp, flags⟩ :: s.members }

def startRun (cfg : Config V) (now arr : Int) (smp : Sample V) (flags : Flags) (lag : Nat)
    (ss : SeriesState V) : SeriesState V × List (Record V) :=
  let r := flushPending cfg now ss
  ({ r.1 with pending := .run (Run.start smp arr flags lag) }, r.2)

def startSummary (cfg : Config V) (now arr : Int) (smp : Sample V) (flags : Flags) (lag : Nat)
    (ss : SeriesState V) : SeriesState V × List (Record V) :=
  let r := flushPending cfg now ss
  ({ r.1 with pending := .summary ((Summary.empty smp.series arr).add smp arr flags lag) }, r.2)

def ladder (cfg : Config V) (sc : SeriesConfig V) (now arr : Int) (smp : Sample V)
    (flags : Flags) (lag : Nat) (ss : SeriesState V) : SeriesState V × List (Record V) :=
  match ss.rung with
  | .pass =>
    ({ ss with heldSuppressed := 0 },
      [sampleRecord cfg sc now smp flags false ss.heldSuppressed lag ss.rung])
  | .dedup =>
    match ss.pending with
    | .run r =>
      if bitsEq r.value smp.value then
        ({ ss with pending := .run (r.extend smp arr flags lag) }, [])
      else startRun cfg now arr smp flags lag ss
    | _ => startRun cfg now arr smp flags lag ss
  | .summarise =>
    match ss.pending with
    | .summary s => ({ ss with pending := .summary (s.add smp arr flags lag) }, [])
    | _ => startSummary cfg now arr smp flags lag ss
  | .sample =>
    let c := satU32 (ss.sampleCounter + 1)
    if sc.sampleKeep == 1 || c % sc.sampleKeep == 1 then
      ({ ss with sampleCounter := c, heldSuppressed := 0 },
        [sampleRecord cfg sc now smp flags true ss.heldSuppressed lag ss.rung])
    else
      ({ ss with sampleCounter := c, heldSuppressed := ss.heldSuppressed + 1 }, [])

/-! ## Per-sample procedure (section 5) -/

def initSeries (sc : SeriesConfig V) (arr : Int) : SeriesState V :=
  { count := 0, lastEventNs := I64_MIN, lastArrivalNs := arr, lastSeq := 0,
    lastValue := nan, hasValue := false, intervalEwmaNs := sc.expectedIntervalNs,
    lagEwmaNs := 0, deadlineNs := satAdd arr (satMul sc.staleFactor sc.expectedIntervalNs),
    missingReported := false, windowStartNs := floorTo arr sc.windowNs, windowCount := 0,
    prevWindowCount := 0, rung := .pass, pending := .none, sampleCounter := 0,
    heldSuppressed := 0 }

/-- Result of the per-series part of `observe`. -/
structure SeriesStep (V : Type) where
  ss : SeriesState V
  out : List (Record V)
  /-- the hot flags computed for the sample -/
  flags : Flags
  /-- the state the checks were evaluated against -/
  pre : SeriesState V

/-- Window roll, escalation, checks, state update and ladder for one sample of a series. -/
def processSeries (cfg : Config V) (sc : SeriesConfig V) (now : Int) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) : SeriesStep V :=
  let r1 := rollWindow cfg sc now now ss0
  let ss2 := { r1.1 with windowCount := satU32 (r1.1.windowCount + 1) }
  let r3 := escalate cfg sc now ss2
  let pre := r3.1
  let flags := hotFlags cfg sc pre smp now pre.windowCount gc
  let ss4 := updateState sc pre smp now (hasFlag flags Flag.DELAYED)
    (hasFlag flags Flag.OUT_OF_ORDER)
  let r5 := ladder cfg sc now now smp flags (lagMs (satSub now smp.eventNs)) ss4
  { ss := r5.1, out := r1.2 ++ r3.2 ++ r5.2, flags, pre }

def observeSeries (cfg : Config V) (st : State V) (smp : Sample V) (ss : SeriesState V) :
    State V × List (Record V) :=
  let st := rollGlobal cfg st
  let r := processSeries cfg (cfg.lookup smp.series) st.now st.globalWindowCount smp ss
  let table := st.table
  let index := st.index
  let st := { st with table := (∅ : Std.HashMap UInt64 (SeriesState V)), index := (∅ : DeadlineIndex) }
  ({ st with table := table.insert smp.series r.ss,
             index := (index.erase (ss.deadlineNs, smp.series)).insert
                        (r.ss.deadlineNs, smp.series) }, r.out)

def observe (cfg : Config V) (st : State V) (smp : Sample V) : State V × List (Record V) :=
  let st := { st with now := max st.now smp.arrivalNs }
  let r := fireStaleness cfg st
  let st := r.1
  match st.table[smp.series]? with
  | none =>
    if st.table.size == cfg.maxSeries then
      ({ st with overflowSeries := st.overflowSeries + 1 },
        r.2 ++ [uncheckedRecord cfg smp (lagMs (satSub st.now smp.eventNs))])
    else
      let r2 := observeSeries cfg st smp (initSeries (cfg.lookup smp.series) st.now)
      (r2.1, r.2 ++ r2.2)
  | some ss =>
    let r2 := observeSeries cfg st smp ss
    (r2.1, r.2 ++ r2.2)

/-! ## Tick and flush (sections 2.2, 7.5) -/

def tick (cfg : Config V) (st : State V) (nowNs : Int) : State V × List (Record V) :=
  fireStaleness cfg { st with now := max st.now nowNs }

/-- Final flush of one series: its pending record, then a `Run` for held samples. -/
def flushSeries (cfg : Config V) (st : State V) (s : UInt64) : State V × List (Record V) :=
  match st.table[s]? with
  | none => (st, [])
  | some ss =>
    let r := flushPending cfg st.now ss
    let o2 := if r.1.heldSuppressed > 0 then [heldRunRecord cfg st.now s r.1] else []
    let table := st.table
    let st := { st with table := (∅ : Std.HashMap UInt64 (SeriesState V)) }
    ({ st with table := table.insert s { r.1 with heldSuppressed := 0 } }, r.2 ++ o2)

def flush (cfg : Config V) (st : State V) : State V × List (Record V) :=
  forEachSeries (flushSeries cfg) st (st.table.keys.mergeSort (fun a b => decide (a ≤ b)))

/-! ## Event streams -/

def step (cs : Config V × State V) : Event V → (Config V × State V) × List (Record V)
  | .config c => ((c, cs.2), [])
  | .sample s => let r := observe cs.1 cs.2 s; ((cs.1, r.1), r.2)
  | .tick t => let r := tick cs.1 cs.2 t; ((cs.1, r.1), r.2)
  | .flush => let r := flush cs.1 cs.2; ((cs.1, r.1), r.2)

def runEvents : Config V × State V → List (Event V) → (Config V × State V) × List (Record V)
  | cs, [] => (cs, [])
  | cs, e :: rest =>
    let r1 := step cs e
    let r2 := runEvents r1.1 rest
    (r2.1, r1.2 ++ r2.2)

end Plausibility
