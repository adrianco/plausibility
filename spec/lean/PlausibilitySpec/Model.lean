import PlausibilitySpec.Types
/-!
# The hot-path state machine (hot-path.md revision 7, sections 5 to 8)

`observe`, `tick` and `flush` are pure functions `Config → State → input → State × List Record`.
Section references are to `docs/spec/hot-path.md`.
-/
namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

/-! ## Table validation (section 2.3) -/

def SeriesConfig.valid (sc : SeriesConfig V) : Bool :=
  sc.windowNs > 0 && sc.expectedIntervalNs > 0 && sc.sampleKeep != 0 && sc.budget != 0 &&
  !isNaN sc.min && !isNaN sc.max && !isNaN sc.maxStep && !lt sc.max sc.min

def Config.valid (c : Config V) : Bool :=
  c.maxSeries != 0 && c.default.valid && c.overrides.fold (fun acc _ sc => acc && sc.valid) true &&
  c.classes.fold (fun acc _ sc => acc && sc.valid) true

/-! ## Verdicts and records (sections 4 and 8) -/

/-- Cold-path flags OR-ed into every verdict for the series while `now < cold_valid_until_ns`;
`UNCHECKED` when the cold path is enabled and its results have expired. -/
def coldPart (cfg : Config V) (sc : SeriesConfig V) (now : Int64) : Flags :=
  bitIf (decide (now < sc.coldValidUntilNs)) (sc.coldFlags &&& Flag.COLD_MASK) |||
  bitIf (cfg.coldEnabled && decide (now ≥ sc.coldValidUntilNs)) Flag.UNCHECKED

def mkVerdict (cfg : Config V) (flags : Flags) (action : Action) (suppressed lag : Nat)
    (rung : Rung) : Verdict :=
  { confidence := confidence flags, action, flags, suppressed, lagMs := lag, rung,
    thresholdVersion := cfg.version }

/-- A run: `action = dedup`, or `sample` for a held run (built at the sample rung). -/
def runRecord (cfg : Config V) (now : Int64) (r : Run V) : Record V :=
  ⟨.run r, mkVerdict cfg (r.flags ||| coldPart cfg (cfg.lookup r.series) now)
    (if r.rung = .sample then .sample else .dedup) (r.count - 1) r.lagMs r.rung⟩

def summaryRecord (cfg : Config V) (now : Int64) (s : Summary V) : Record V :=
  ⟨.summary s, mkVerdict cfg (s.flags ||| coldPart cfg (cfg.lookup s.series) now) .summarise
    (s.count - 1) s.lagMs s.rung⟩

def missingRecord (cfg : Config V) (now : Int64) (series : UInt64) (deadline : Int64)
    (rung : Rung) : Record V :=
  ⟨.missing series deadline,
    mkVerdict cfg (Flag.MISSING ||| coldPart cfg (cfg.lookup series) now) .missing 0 0 rung⟩

/-- A `Sample` record at rung pass (`kept = false`) or sample (`kept = true`). -/
def sampleRecord (cfg : Config V) (_sc : SeriesConfig V) (now : Int64) (smp : Sample V)
    (flags : Flags) (kept : Bool) (suppressed lag : Nat) (rung : Rung)
    (members : List (Member V)) : Record V :=
  let f := flags ||| coldPart cfg (cfg.lookup smp.series) now
  let action := if kept then Action.sample
    else if hasFlag f Flag.HAZARDS then Action.annotate else Action.pass
  ⟨.sample smp members, mkVerdict cfg f action suppressed lag rung⟩

/-- Section 5 step 2: a new series beyond the cardinality cap. -/
def uncheckedRecord (cfg : Config V) (smp : Sample V) (lag : Nat) : Record V :=
  ⟨.sample smp [⟨smp, Flag.UNCHECKED⟩], mkVerdict cfg Flag.UNCHECKED .pass 0 lag .pass⟩

/-- The held run of section 4. -/
def heldRun (s : UInt64) (ss : SeriesState V) : Run V :=
  { series := s, value := ss.heldValue, count := ss.heldSuppressed,
    firstNs := ss.heldFirstNs, lastNs := ss.heldLastNs,
    flags := ss.heldFlags ||| Flag.SUMMARISED, lagMs := ss.heldLagMs, rung := .sample,
    members := ss.heldMembers }

/-- Emit the held run if `held_suppressed > 0`, resetting `held_suppressed` and `held_flags`. -/
def emitHeld (cfg : Config V) (now : Int64) (s : UInt64) (ss : SeriesState V) :
    SeriesState V × List (Record V) :=
  if ss.heldSuppressed > 0 then
    ({ ss with heldSuppressed := 0, heldFlags := 0, heldMembers := [] },
      [runRecord cfg now (heldRun s ss)])
  else (ss, [])

/-! ## Flush of a pending record (section 7.5) -/

def flushPending (cfg : Config V) (now : Int64) (ss : SeriesState V) :
    SeriesState V × List (Record V) :=
  match ss.pending with
  | .none => (ss, [])
  | .run r => ({ ss with pending := .none }, [runRecord cfg now r])
  | .summary s => ({ ss with pending := .none }, [summaryRecord cfg now s])

/-! ## Iterating over a list of series -/

def forEachSeries (f : State V → UInt64 → State V × List (Record V)) :
    State V → List UInt64 → State V × List (Record V)
  | st, [] => (st, [])
  | st, s :: rest =>
    let r1 := f st s
    let r2 := forEachSeries f r1.1 rest
    (r2.1, r1.2 ++ r2.2)

/-! ## Missing updates (section 6.1) -/

/-- Fire staleness for one series: flush its pending record and held run, then `Missing`. -/
def fireOne (cfg : Config V) (st : State V) (s : UInt64) : State V × List (Record V) :=
  match st.table[s]? with
  | none => (st, [])
  | some ss =>
    if decide (ss.deadlineNs ≤ st.now) && !ss.missingReported then
      let r1 := flushPending cfg st.now ss
      let r2 := emitHeld cfg st.now s r1.1
      let ss2 := { r2.1 with missingReported := true }
      let table := st.table
      let st := { st with table := (∅ : Std.HashMap UInt64 (SeriesState V)) }
      ({ st with table := table.insert s ss2 },
        r1.2 ++ r2.2 ++ [missingRecord cfg st.now s ss.deadlineNs ss2.rung])
    else (st, [])

/-- Reference definition of the series due to fire: every series with `deadline_ns <= now`
and `missing_reported` false, in ascending `(deadline_ns, series)` order. -/
def refDue (st : State V) : List UInt64 :=
  let due := st.table.fold (init := []) fun acc s ss =>
    if decide (ss.deadlineNs ≤ st.now) && !ss.missingReported then (ss.deadlineNs, s) :: acc
    else acc
  (due.mergeSort (fun a b => cmpDeadline a b != .gt)).map (·.2)

/-- Pop index entries with `deadline <= now` in ascending order (the timer-wheel stand-in). -/
def collectDue (now : Int64) : Nat → DeadlineIndex → List (Int64 × UInt64) →
    DeadlineIndex × List (Int64 × UInt64)
  | 0, idx, acc => (idx, acc.reverse)
  | n + 1, idx, acc =>
    match idx.min? with
    | some e => if decide (e.1 ≤ now) then collectDue now n (idx.erase e) (e :: acc)
                else (idx, acc.reverse)
    | none => (idx, acc.reverse)

def fireStaleness (cfg : Config V) (st : State V) : State V × List (Record V) :=
  if st.referenceStaleness then forEachSeries (fireOne cfg) st (refDue st)
  else
    match st.index.min? with
    | some e =>
      if decide (e.1 ≤ st.now) then
        let r := collectDue st.now st.index.size st.index []
        forEachSeries (fireOne cfg) { st with index := r.1 } (r.2.map (·.2))
      else (st, [])
    | none => (st, [])

/-! ## Spike ladder windows and rungs (sections 7.1, 7.2) -/

def target (budget c : Nat) : Rung :=
  if c ≤ budget then .pass
  else if c ≤ 4 * budget then .dedup
  else if c ≤ 16 * budget then .summarise
  else .sample

/-- Set the rung; on entering the sample rung, `sample_counter = 0`. -/
def setRung (ss : SeriesState V) (r : Rung) : SeriesState V :=
  if r = .sample && ss.rung ≠ .sample then { ss with rung := r, sampleCounter := 0 }
  else { ss with rung := r }

/-- Emit the held run if the series has just left the sample rung. -/
def leaveSample (cfg : Config V) (now : Int64) (s : UInt64) (wasSample : Bool)
    (ss : SeriesState V) : SeriesState V × List (Record V) :=
  if wasSample && ss.rung ≠ .sample then emitHeld cfg now s ss else (ss, [])

/-- Section 7.1 window roll: new start and previous count; flush the pending record; then
de-escalate, emitting the held run when leaving the sample rung. -/
def rollWindow (cfg : Config V) (sc : SeriesConfig V) (s : UInt64) (now arr : Int64)
    (ss : SeriesState V) : SeriesState V × List (Record V) :=
  if decide (arr ≥ satAdd ss.windowStartNs sc.windowNs) then
    let newStart := floorTo arr sc.windowNs
    let prev := if newStart == satAdd ss.windowStartNs sc.windowNs then ss.windowCount else 0
    let ss1 := { ss with prevWindowCount := prev, windowCount := 0, windowStartNs := newStart }
    let r1 := flushPending cfg now ss1
    let newRung := Rung.max (target sc.budget prev) r1.1.rung.down
    let r2 := leaveSample cfg now s (r1.1.rung = .sample) (setRung r1.1 newRung)
    (r2.1, r1.2 ++ r2.2)
  else (ss, [])

/-- Escalation within a window: flush the old rung's pending record, then raise the rung. -/
def escalate (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (ss : SeriesState V) :
    SeriesState V × List (Record V) :=
  let t := target sc.budget ss.windowCount
  if t.toNat > ss.rung.toNat then
    let r := flushPending cfg now ss
    (setRung r.1 t, r.2)
  else (ss, [])

/-- The global window: length is the default `window_ns`; it starts at the first counted
sample's arrival floored. -/
def rollGlobal (cfg : Config V) (st : State V) : State V :=
  let w := cfg.default.windowNs
  let st :=
    if !st.globalStarted || decide (st.now ≥ satAdd st.globalWindowStartNs w) then
      { st with globalStarted := true, globalWindowStartNs := floorTo st.now w,
                globalWindowCount := 0 }
    else st
  { st with globalWindowCount := satU32 (st.globalWindowCount + 1) }

/-! ## Checks (sections 6.2 to 6.7) -/

/-- Section 6.1a: the source restarted (a newer counter epoch). -/
def epochChangeB (pre : SeriesState V) (smp : Sample V) : Bool :=
  smp.startNs != 0 && pre.lastStartNs != 0 && decide (smp.startNs > pre.lastStartNs)

/-- Section 6.1a: a sample from before the restart. -/
def oldEpochB (pre : SeriesState V) (smp : Sample V) : Bool :=
  smp.startNs != 0 && pre.lastStartNs != 0 && decide (smp.startNs < pre.lastStartNs)

def outOfOrderB (pre : SeriesState V) (smp : Sample V) : Bool :=
  (smp.seq != 0 && pre.lastSeq != 0 && decide (smp.seq ≤ pre.lastSeq) &&
    !epochChangeB pre smp) ||
  oldEpochB pre smp ||
  decide (smp.eventNs < pre.lastEventNs) ||
  (decide (smp.eventNs = pre.lastEventNs) && pre.hasValue && bitsEq smp.value pre.lastValue)

/-- Section 6.2 (the counter-decrease rule applies only when not out of order). -/
def overflowB (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) : Bool :=
  let v := smp.value
  (!isNaN v && lt sc.max v) ||
  (isPosInf v && isFinite sc.max) ||
  (isNegInf v && isFinite sc.min) ||
  (sc.kind == .counter && pre.hasValue && lt v pre.lastValue && !outOfOrderB pre smp &&
    !epochChangeB pre smp) ||
  (sc.kind == .counter && lt v zero)

/-- The future-timestamp condition of 6.3. -/
def futureB (sc : SeriesConfig V) (smp : Sample V) (arr : Int64) : Bool :=
  decide (smp.eventNs > satAdd arr sc.futureToleranceNs)

def corruptB (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) (arr : Int64) :
    Bool :=
  isNaN smp.value ||
  (lt smp.value sc.min && sc.kind != .counter && !isInf smp.value) ||
  (sc.kind == .gauge && pre.hasValue && isFinite pre.lastValue && isFinite smp.value &&
    lt sc.maxStep (ValueOps.abs (ValueOps.sub smp.value pre.lastValue))) ||
  futureB sc smp arr

def tooRapidB (cfg : Config V) (sc : SeriesConfig V) (wc gc : Nat) : Bool :=
  decide (wc > sc.budget) || decide (gc > cfg.globalBudget)

def delayedB (sc : SeriesConfig V) (pre : SeriesState V) (lag : Int64) : Bool :=
  decide (pre.count ≥ sc.warmup) &&
  decide (lag > max sc.lagFloorNs (satMul (Int64.ofNat sc.lagFactor) pre.lagEwmaNs))

/-- `interval_ewma_ns` after section 6.8 step 1 (a gap already reported missing is not fed
into the estimate). -/
def intervalAfter (pre : SeriesState V) (arr : Int64) : Int64 :=
  if pre.count > 0 && !pre.missingReported then
    ewma3 pre.intervalEwmaNs (satSub arr pre.lastArrivalNs)
  else pre.intervalEwmaNs

/-- `count` after section 6.8 step 5 (`u64`, saturating). -/
def countAfter (pre : SeriesState V) : Nat := satU64 (pre.count + 1)

/-- Section 6.6, with the updated EWMA and (6.5a) the pre-sample count. -/
def infrequentB (sc : SeriesConfig V) (pre : SeriesState V) (arr : Int64) : Bool :=
  decide (pre.count ≥ sc.warmup) &&
  decide (intervalAfter pre arr > satMul (Int64.ofNat sc.infrequentFactor) sc.expectedIntervalNs)

def mkFlags (missing overflow corrupt ooo rapid infrequent delayed : Bool) : Flags :=
  bitIf missing Flag.MISSING ||| bitIf overflow Flag.OVERFLOW ||| bitIf corrupt Flag.CORRUPT |||
  bitIf ooo Flag.OUT_OF_ORDER ||| bitIf rapid Flag.TOO_RAPID |||
  bitIf infrequent Flag.INFREQUENT ||| bitIf delayed Flag.DELAYED

/-- The hot-path flags of a sample, computed against the series state `pre` before the
sample, with window counts `wc` (series) and `gc` (global) after the roll and increment. -/
def hotFlags (cfg : Config V) (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V)
    (arr : Int64) (wc gc : Nat) : Flags :=
  mkFlags pre.missingReported (overflowB sc pre smp) (corruptB sc pre smp arr)
    (outOfOrderB pre smp) (tooRapidB cfg sc wc gc) (infrequentB sc pre arr)
    (delayedB sc pre (satSub arr smp.eventNs))

/-! ## State update (section 6.8) -/

def updateState (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) (arr : Int64)
    (delayed ooo : Bool) : SeriesState V :=
  let lag := satSub arr smp.eventNs
  { pre with
    intervalEwmaNs := intervalAfter pre arr
    lagEwmaNs := if delayed then pre.lagEwmaNs else ewma3 pre.lagEwmaNs (max lag 0)
    lastEventNs := if ooo || futureB sc smp arr then pre.lastEventNs else smp.eventNs
    lastSeq := if !ooo && (smp.seq != 0 || epochChangeB pre smp) then smp.seq else pre.lastSeq
    lastStartNs := if !ooo && smp.startNs != 0 then smp.startNs else pre.lastStartNs
    lastValue := if isNaN smp.value || ooo then pre.lastValue else smp.value
    hasValue := if isNaN smp.value || ooo then pre.hasValue else true
    lastArrivalNs := arr
    count := countAfter pre
    deadlineNs := satAdd arr (satMul (Int64.ofNat sc.staleFactor) sc.expectedIntervalNs)
    missingReported := false }

/-! ## Records per rung (section 7.3) -/

def Run.start (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat) (rung : Rung) :
    Run V :=
  { series := smp.series, value := smp.value, count := 1, firstNs := arr, lastNs := arr,
    flags := flags ||| Flag.SUMMARISED, lagMs := lag, rung, members := [⟨smp, flags⟩] }

def Run.extend (r : Run V) (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat) :
    Run V :=
  { r with count := r.count + 1, lastNs := arr, flags := r.flags ||| flags, lagMs := lag,
           members := ⟨smp, flags⟩ :: r.members }

def Summary.empty (series : UInt64) (arr : Int64) (rung : Rung) : Summary V :=
  { series, count := 0, sum := zero, min := nan, max := nan, last := nan,
    firstNs := arr, lastNs := arr, sketch := {}, flags := Flag.SUMMARISED, lagMs := 0, rung,
    members := [] }

def Summary.add (s : Summary V) (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat) :
    Summary V :=
  let v := smp.value
  { s with
    count := s.count + 1
    sum := if isNaN v then s.sum else ValueOps.add s.sum v
    min := if isNaN v then s.min else if isNaN s.min || lt v s.min then v else s.min
    max := if isNaN v then s.max else if isNaN s.max || lt s.max v then v else s.max
    last := v, lastNs := arr, sketch := s.sketch.insert v, flags := s.flags ||| flags,
    lagMs := lag, members := ⟨smp, flags⟩ :: s.members }

def startRun (cfg : Config V) (now arr : Int64) (smp : Sample V) (flags : Flags) (lag : Nat)
    (ss : SeriesState V) : SeriesState V × List (Record V) :=
  let r := flushPending cfg now ss
  ({ r.1 with pending := .run (Run.start smp arr flags lag ss.rung) }, r.2)

def startSummary (cfg : Config V) (now arr : Int64) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) : SeriesState V × List (Record V) :=
  let r := flushPending cfg now ss
  ({ r.1 with pending :=
      .summary ((Summary.empty smp.series arr ss.rung).add smp arr flags lag) }, r.2)

/-- Emit a `Sample` record that also accounts for the held samples (their flags OR-ed in),
and reset the held state. At the pass rung nothing is held (it is emitted on leaving the
sample rung), so this is the plain pass/annotate record there. -/
def emitSample (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (smp : Sample V)
    (flags : Flags) (kept : Bool) (lag : Nat) (ss : SeriesState V) :
    SeriesState V × List (Record V) :=
  ({ ss with heldSuppressed := 0, heldFlags := 0, heldMembers := [] },
    [sampleRecord cfg sc now smp (flags ||| ss.heldFlags) kept ss.heldSuppressed lag ss.rung
      (⟨smp, flags⟩ :: ss.heldMembers)])

/-- Drop a sample at the sample rung, holding it for later accounting. -/
def holdSample (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat)
    (ss : SeriesState V) : SeriesState V :=
  { ss with heldSuppressed := ss.heldSuppressed + 1, heldFlags := ss.heldFlags ||| flags,
            heldValue := smp.value, heldLastNs := arr,
            heldFirstNs := if ss.heldSuppressed == 0 then arr else ss.heldFirstNs,
            heldLagMs := lag, heldMembers := ⟨smp, flags⟩ :: ss.heldMembers }

def ladder (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64) (smp : Sample V)
    (flags : Flags) (lag : Nat) (ss : SeriesState V) : SeriesState V × List (Record V) :=
  match ss.rung with
  | .pass => emitSample cfg sc now smp flags false lag ss
  | .dedup =>
    match ss.pending with
    | .run r =>
      -- size limit: a run whose count reached u32::MAX is flushed first (revision 5)
      if bitsEq r.value smp.value && decide (r.count < U32_MAX) then
        ({ ss with pending := .run (r.extend smp arr flags lag) }, [])
      else startRun cfg now arr smp flags lag ss
    | _ => startRun cfg now arr smp flags lag ss
  | .summarise =>
    match ss.pending with
    | .summary s =>
      if decide (s.count < U32_MAX) then
        ({ ss with pending := .summary (s.add smp arr flags lag) }, [])
      else startSummary cfg now arr smp flags lag ss
    | _ => startSummary cfg now arr smp flags lag ss
  | .sample =>
    -- `sample_counter` is a u32 that wraps (revision 5)
    let c := (ss.sampleCounter + 1) % 4294967296
    let ss := { ss with sampleCounter := c }
    if sc.sampleKeep == 1 || c % sc.sampleKeep == 1 then
      emitSample cfg sc now smp flags true lag ss
    else
      -- never let `held_suppressed` saturate: emit the held run first (revision 4)
      let r := if ss.heldSuppressed ≥ U32_MAX then emitHeld cfg now smp.series ss else (ss, [])
      (holdSample smp arr flags lag r.1, r.2)

/-! ## Per-sample procedure (section 5) -/

def initSeries (sc : SeriesConfig V) (arr : Int64) : SeriesState V :=
  { count := 0, lastEventNs := Int64.minValue, lastArrivalNs := arr, lastSeq := 0,
    lastStartNs := 0,
    lastValue := nan, hasValue := false, intervalEwmaNs := sc.expectedIntervalNs,
    lagEwmaNs := 0,
    deadlineNs := satAdd arr (satMul (Int64.ofNat sc.staleFactor) sc.expectedIntervalNs),
    missingReported := false, windowStartNs := floorTo arr sc.windowNs, windowCount := 0,
    prevWindowCount := 0, rung := .pass, pending := .none, sampleCounter := 0,
    heldSuppressed := 0, heldFlags := 0, heldValue := nan, heldFirstNs := 0, heldLastNs := 0,
    heldLagMs := 0, heldMembers := [] }

/-- Result of the per-series part of `observe`. -/
structure SeriesStep (V : Type) where
  ss : SeriesState V
  out : List (Record V)
  /-- the hot flags computed for the sample -/
  flags : Flags
  /-- the state the checks were evaluated against -/
  pre : SeriesState V

/-- Window roll, escalation, checks, state update and ladder for one sample of series `s`. -/
def processSeries (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) : SeriesStep V :=
  let r1 := rollWindow cfg sc smp.series now now ss0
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
  let r := processSeries cfg (cfg.resolve smp.series smp.cls) st.now st.globalWindowCount smp ss
  let table := st.table
  let index := st.index
  let st := { st with table := (∅ : Std.HashMap UInt64 (SeriesState V)),
                      index := (∅ : DeadlineIndex) }
  ({ st with table := table.insert smp.series r.ss,
             index := (index.erase (ss.deadlineNs, smp.series)).insert
                        (r.ss.deadlineNs, smp.series) }, r.out)

/-- Section 2.2a (revision 6): flush the series' pending record and held run, then delete its
state and staleness entry. No `Missing` record. -/
def retire (cfg : Config V) (st : State V) (s : UInt64) : State V × List (Record V) :=
  match st.table[s]? with
  | none => (st, [])
  | some ss =>
    let r1 := flushPending cfg st.now ss
    let r2 := emitHeld cfg st.now s r1.1
    let table := st.table
    let st := { st with table := (∅ : Std.HashMap UInt64 (SeriesState V)) }
    ({ st with table := table.erase s, index := st.index.erase (ss.deadlineNs, s) },
      r1.2 ++ r2.2)

/-- Section 5 steps 2 to 5 for a sample already keyed by its effective series: the cap check,
then the per-series update. -/
def observeRest (cfg : Config V) (smp : Sample V) (st : State V) : State V × List (Record V) :=
  match st.table[smp.series]? with
  | none =>
    if st.table.size ≥ cfg.maxSeries then
      ({ st with overflowSeries := st.overflowSeries + 1 },
        [uncheckedRecord cfg smp (lagMs (satSub st.now smp.eventNs))])
    else observeSeries cfg st smp (initSeries (cfg.resolve smp.series smp.cls) st.now)
  | some ss => observeSeries cfg st smp ss

/-- Section 5 step 1a (revision 7): a sample whose series has another representative retires
the state its own id still holds (from before it joined the cluster, or from when it was the
representative), exactly as `retire`. -/
def clusterRetire (cfg : Config V) (st : State V) (smp : Sample V) :
    State V × List (Record V) :=
  if cfg.rep smp.series = smp.series then (st, []) else retire cfg st smp.series

def observe (cfg : Config V) (st : State V) (smp : Sample V) : State V × List (Record V) :=
  let st := { st with now := max st.now smp.arrivalNs }
  let r := fireStaleness cfg st
  let r1 := clusterRetire cfg r.1 smp
  let r2 := observeRest cfg (smp.keyed cfg) r1.1
  (r2.1, r.2 ++ r1.2 ++ r2.2)

/-! ## Tick and flush (sections 2.2, 7.5) -/

def tick (cfg : Config V) (st : State V) (nowNs : Int64) : State V × List (Record V) :=
  fireStaleness cfg { st with now := max st.now nowNs }

/-- Final flush of one series: its pending record, then the held run. -/
def flushSeries (cfg : Config V) (st : State V) (s : UInt64) : State V × List (Record V) :=
  match st.table[s]? with
  | none => (st, [])
  | some ss =>
    let r1 := flushPending cfg st.now ss
    let r2 := emitHeld cfg st.now s r1.1
    let table := st.table
    let st := { st with table := (∅ : Std.HashMap UInt64 (SeriesState V)) }
    ({ st with table := table.insert s r2.1 }, r1.2 ++ r2.2)

def flush (cfg : Config V) (st : State V) : State V × List (Record V) :=
  forEachSeries (flushSeries cfg) st (st.table.keys.mergeSort (fun a b => decide (a ≤ b)))

/-! ## Event streams -/

/-- The table in force after an event: a `config` event replaces it only if the new table is
valid and newer (section 2.3); every other event keeps it. -/
def Config.next (c : Config V) : Event V → Config V
  | .config c' => if c'.valid && decide (c'.version > c.version) then c' else c
  | _ => c

/-- A later table replaces the current one only if it is valid and newer (section 2.3). -/
def step (cs : Config V × State V) : Event V → (Config V × State V) × List (Record V)
  | .config c =>
    if c.valid && decide (c.version > cs.1.version) then ((c, cs.2), [])
    else ((cs.1, { cs.2 with rejectedTables := cs.2.rejectedTables + 1 }), [])
  | .sample s => let r := observe cs.1 cs.2 s; ((cs.1, r.1), r.2)
  | .tick t => let r := tick cs.1 cs.2 t; ((cs.1, r.1), r.2)
  | .flush => let r := flush cs.1 cs.2; ((cs.1, r.1), r.2)
  | .retire s => let r := retire cs.1 cs.2 s; ((cs.1, r.1), r.2)

def runEvents : Config V × State V → List (Event V) → (Config V × State V) × List (Record V)
  | cs, [] => (cs, [])
  | cs, e :: rest =>
    let r1 := step cs e
    let r2 := runEvents r1.1 rest
    (r2.1, r1.2 ++ r2.2)

end Plausibility
