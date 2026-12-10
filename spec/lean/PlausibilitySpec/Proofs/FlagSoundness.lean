import PlausibilitySpec.Proofs.Series
/-!
# Section 10 (4): flag soundness and completeness

Each hot-path condition of hot-path.md section 6 is transcribed below as a `Prop`, written
from the prose independently of the executable Boolean code in `Model.lean`. For every flag,
the flag is in the computed flags **iff** its condition holds, for the state the sample is
checked against (`processSeries` evaluates the checks against the series state before the
sample: the window roll and escalation that precede the checks change only window, rung and
pending fields, see `checkFields_pre`).
-/
set_option linter.unusedSectionVars false

namespace Plausibility.Spec

open Plausibility
variable {V : Type} [ValueOps V]
open ValueOps

/-- 6.1: a sample arriving after its series was reported missing. -/
def MissingCond (pre : SeriesState V) : Prop := pre.missingReported = true

/-- 6.1a: a declared restart (newer counter epoch). -/
def EpochChange (pre : SeriesState V) (smp : Sample V) : Prop :=
  smp.startNs ≠ 0 ∧ pre.lastStartNs ≠ 0 ∧ smp.startNs > pre.lastStartNs

/-- 6.1a: a sample from an older counter epoch. -/
def OldEpoch (pre : SeriesState V) (smp : Sample V) : Prop :=
  smp.startNs ≠ 0 ∧ pre.lastStartNs ≠ 0 ∧ smp.startNs < pre.lastStartNs

/-- 6.4, including the exact-duplicate rule (guarded by `has_value`). -/
def OutOfOrderCond (pre : SeriesState V) (smp : Sample V) : Prop :=
  (smp.seq ≠ 0 ∧ pre.lastSeq ≠ 0 ∧ smp.seq ≤ pre.lastSeq ∧ ¬ EpochChange pre smp) ∨
  OldEpoch pre smp ∨
  smp.eventNs < pre.lastEventNs ∨
  (smp.eventNs = pre.lastEventNs ∧ pre.hasValue = true ∧ bitsEq smp.value pre.lastValue = true)

/-- 6.2 -/
def OverflowCond (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) : Prop :=
  let v := smp.value
  -- `value > max` (and value is not NaN)
  (lt sc.max v = true ∧ isNaN v = false) ∨
  -- `value` is `+inf` and `max` is finite, or `-inf` and `min` is finite
  (isInf v = true ∧ signBit v = false ∧ isNaN sc.max = false ∧ isInf sc.max = false) ∨
  (isInf v = true ∧ signBit v = true ∧ isNaN sc.min = false ∧ isInf sc.min = false) ∨
  -- counter reset or wrap, unless out of order or a declared restart
  (sc.kind = .counter ∧ pre.hasValue = true ∧ lt v pre.lastValue = true ∧
    ¬ OutOfOrderCond pre smp ∧ ¬ EpochChange pre smp) ∨
  -- counter sign flip
  (sc.kind = .counter ∧ lt v zero = true)

/-- 6.3 -/
def CorruptCond (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) (arr : Int64) :
    Prop :=
  isNaN smp.value = true ∨
  -- below `min`, not a counter, not infinite (infinities are overflow)
  (lt smp.value sc.min = true ∧ sc.kind ≠ .counter ∧ isInf smp.value = false) ∨
  (sc.kind = .gauge ∧ pre.hasValue = true ∧
    isNaN pre.lastValue = false ∧ isInf pre.lastValue = false ∧
    isNaN smp.value = false ∧ isInf smp.value = false ∧
    lt sc.maxStep (abs (sub smp.value pre.lastValue)) = true) ∨
  smp.eventNs > satAdd arr sc.futureToleranceNs

/-- 6.5: `wc` and `gc` are the series and global window counts including this sample. -/
def TooRapidCond (cfg : Config V) (sc : SeriesConfig V) (wc gc : Nat) : Prop :=
  wc > sc.budget ∨ gc > cfg.globalBudget

/-- 6.6, with the EWMA as updated by 6.8 step 1 (not fed a gap already reported missing) and
(6.5a) the pre-sample count. -/
def InfrequentCond (sc : SeriesConfig V) (pre : SeriesState V) (arr : Int64) : Prop :=
  let ewmaUpd := if pre.count > 0 ∧ pre.missingReported = false
    then ewma3 pre.intervalEwmaNs (satSub arr pre.lastArrivalNs) else pre.intervalEwmaNs
  pre.count ≥ sc.warmup ∧
    ewmaUpd > satMul (Int64.ofNat sc.infrequentFactor) sc.expectedIntervalNs

/-- 6.7 -/
def DelayedCond (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V) (arr : Int64) :
    Prop :=
  let lag := satSub arr smp.eventNs
  pre.count ≥ sc.warmup ∧
    lag > max sc.lagFloorNs (satMul (Int64.ofNat sc.lagFactor) pre.lagEwmaNs)

end Plausibility.Spec

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps Spec

/-! ## Bits of `mkFlags` -/

section
variable (a b c d e f g : Bool)
theorem mkFlags_missing : hasFlag (mkFlags a b c d e f g) Flag.MISSING = a := by
  unfold mkFlags hasFlag bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
theorem mkFlags_overflow : hasFlag (mkFlags a b c d e f g) Flag.OVERFLOW = b := by
  unfold mkFlags hasFlag bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
theorem mkFlags_corrupt : hasFlag (mkFlags a b c d e f g) Flag.CORRUPT = c := by
  unfold mkFlags hasFlag bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
theorem mkFlags_ooo : hasFlag (mkFlags a b c d e f g) Flag.OUT_OF_ORDER = d := by
  unfold mkFlags hasFlag bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
theorem mkFlags_rapid : hasFlag (mkFlags a b c d e f g) Flag.TOO_RAPID = e := by
  unfold mkFlags hasFlag bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
theorem mkFlags_infrequent : hasFlag (mkFlags a b c d e f g) Flag.INFREQUENT = f := by
  unfold mkFlags hasFlag bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
theorem mkFlags_delayed : hasFlag (mkFlags a b c d e f g) Flag.DELAYED = g := by
  unfold mkFlags hasFlag bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
/-- No other bits: the hot flags never contain cold-path, `UNCHECKED` or `SUMMARISED` bits. -/
theorem mkFlags_only_hot : (mkFlags a b c d e f g) &&& ~~~(0x00FD : Flags) = 0 := by
  unfold mkFlags bitIf Flag.MISSING Flag.OVERFLOW Flag.CORRUPT Flag.OUT_OF_ORDER
    Flag.TOO_RAPID Flag.INFREQUENT Flag.DELAYED
  cases a <;> cases b <;> cases c <;> cases d <;> cases e <;> cases f <;> cases g <;> decide
end

/-! ## Soundness and completeness of each hot flag -/

section
variable (cfg : Config V) (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V)
  (arr : Int64) (wc gc : Nat)

theorem missing_iff :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.MISSING = true ↔ MissingCond pre := by
  simp [hotFlags, mkFlags_missing, MissingCond]

theorem overflow_iff :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OVERFLOW = true ↔
      OverflowCond sc pre smp := by
  simp only [hotFlags, mkFlags_overflow, overflowB, OverflowCond, OutOfOrderCond, outOfOrderB,
    EpochChange, OldEpoch, epochChangeB, oldEpochB,
    isPosInf, isNegInf, isFinite, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq, ne_eq,
    Bool.not_eq_eq_eq_not, Bool.not_true]
  grind (splits := 100)

theorem corrupt_iff :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.CORRUPT = true ↔
      CorruptCond sc pre smp arr := by
  simp only [hotFlags, mkFlags_corrupt, corruptB, CorruptCond, isFinite, futureB,
    Bool.or_eq_true, Bool.and_eq_true, Bool.not_eq_true', beq_iff_eq, bne_iff_ne, ne_eq,
    decide_eq_true_eq]
  grind (splits := 100)

theorem outOfOrder_iff :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OUT_OF_ORDER = true ↔
      OutOfOrderCond pre smp := by
  simp only [hotFlags, mkFlags_ooo, outOfOrderB, OutOfOrderCond, EpochChange, OldEpoch,
    epochChangeB, oldEpochB, Bool.not_eq_eq_eq_not, Bool.not_true, Bool.or_eq_true,
    Bool.and_eq_true, bne_iff_ne, ne_eq, decide_eq_true_eq]
  grind (splits := 100)

theorem tooRapid_iff :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.TOO_RAPID = true ↔
      TooRapidCond cfg sc wc gc := by
  simp [hotFlags, mkFlags_rapid, tooRapidB, TooRapidCond]

theorem infrequent_iff :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.INFREQUENT = true ↔
      InfrequentCond sc pre arr := by
  simp [hotFlags, mkFlags_infrequent, infrequentB, InfrequentCond, intervalAfter]

theorem delayed_iff :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.DELAYED = true ↔
      DelayedCond sc pre smp arr := by
  simp [hotFlags, mkFlags_delayed, delayedB, DelayedCond]

end

/-! ## The checks in `observe` see the state before the sample -/

/-- The fields the checks read. -/
def SeriesState.checkFields (ss : SeriesState V) :=
  (ss.count, ss.lastEventNs, ss.lastArrivalNs, ss.lastSeq, ss.lastStartNs, ss.hasValue,
    ss.intervalEwmaNs, ss.lagEwmaNs, ss.missingReported)

theorem setRung_fields (ss : SeriesState V) (r : Rung) :
    (setRung ss r).count = ss.count ∧
    (setRung ss r).lastEventNs = ss.lastEventNs ∧
    (setRung ss r).lastArrivalNs = ss.lastArrivalNs ∧
    (setRung ss r).lastSeq = ss.lastSeq ∧
    (setRung ss r).lastStartNs = ss.lastStartNs ∧
    (setRung ss r).hasValue = ss.hasValue ∧
    (setRung ss r).intervalEwmaNs = ss.intervalEwmaNs ∧
    (setRung ss r).lagEwmaNs = ss.lagEwmaNs ∧
    (setRung ss r).missingReported = ss.missingReported ∧
    (setRung ss r).lastValue = ss.lastValue ∧
    (setRung ss r).windowCount = ss.windowCount := by
  unfold setRung; split <;> simp

theorem leaveSample_fields (cfg : Config V) (now : Int64) (k : UInt64) (b : Bool)
    (ss : SeriesState V) :
    (leaveSample cfg now k b ss).1.count = ss.count ∧
    (leaveSample cfg now k b ss).1.lastEventNs = ss.lastEventNs ∧
    (leaveSample cfg now k b ss).1.lastArrivalNs = ss.lastArrivalNs ∧
    (leaveSample cfg now k b ss).1.lastSeq = ss.lastSeq ∧
    (leaveSample cfg now k b ss).1.lastStartNs = ss.lastStartNs ∧
    (leaveSample cfg now k b ss).1.hasValue = ss.hasValue ∧
    (leaveSample cfg now k b ss).1.intervalEwmaNs = ss.intervalEwmaNs ∧
    (leaveSample cfg now k b ss).1.lagEwmaNs = ss.lagEwmaNs ∧
    (leaveSample cfg now k b ss).1.missingReported = ss.missingReported ∧
    (leaveSample cfg now k b ss).1.lastValue = ss.lastValue ∧
    (leaveSample cfg now k b ss).1.windowCount = ss.windowCount := by
  unfold leaveSample emitHeld
  split
  · split <;> simp
  · simp

theorem rollWindow_fields (cfg : Config V) (sc : SeriesConfig V) (k : UInt64) (now arr : Int64)
    (ss : SeriesState V) :
    (rollWindow cfg sc k now arr ss).1.checkFields = ss.checkFields ∧
      (rollWindow cfg sc k now arr ss).1.lastValue = ss.lastValue ∧
      (rollWindow cfg sc k now arr ss).1.windowCount =
        (if arr ≥ satAdd ss.windowStartNs sc.windowNs then 0 else ss.windowCount) := by
  unfold rollWindow
  split
  · rename_i hc
    simp at hc
    simp [leaveSample_fields, setRung_fields, flushPending_fst, SeriesState.checkFields, hc]
  · rename_i hc
    have : ¬ (arr ≥ satAdd ss.windowStartNs sc.windowNs) := by simpa using hc
    simp [this]

theorem escalate_fields (cfg : Config V) (sc : SeriesConfig V) (now : Int64)
    (ss : SeriesState V) :
    (escalate cfg sc now ss).1.checkFields = ss.checkFields ∧
      (escalate cfg sc now ss).1.lastValue = ss.lastValue ∧
      (escalate cfg sc now ss).1.windowCount = ss.windowCount := by
  unfold escalate
  dsimp only
  split
  · simp [setRung_fields, flushPending_fst, SeriesState.checkFields]
  · simp

/-- In `processSeries`, the window roll and escalation before the checks change no field the
checks read (the value is compared with `lastValue`, also unchanged). -/
theorem checkFields_pre (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) :
    (processSeries cfg sc now gc smp ss0).pre.checkFields = ss0.checkFields ∧
      (processSeries cfg sc now gc smp ss0).pre.lastValue = ss0.lastValue := by
  simp only [processSeries]
  obtain ⟨a1, a2, _⟩ := rollWindow_fields cfg sc smp.series now now ss0
  obtain ⟨b1, b2, _⟩ := escalate_fields cfg sc now
    { (rollWindow cfg sc smp.series now now ss0).1 with
      windowCount := satU32 ((rollWindow cfg sc smp.series now now ss0).1.windowCount + 1) }
  refine ⟨?_, ?_⟩
  · rw [b1]; simp only [SeriesState.checkFields] at a1 ⊢; exact a1
  · rw [b2]; exact a2

/-- The window count the `TOO_RAPID` check uses: after the roll (7.1) and the increment. -/
theorem windowCount_pre (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) :
    (processSeries cfg sc now gc smp ss0).pre.windowCount =
      satU32 ((if now ≥ satAdd ss0.windowStartNs sc.windowNs then 0 else ss0.windowCount) + 1) := by
  simp only [processSeries]
  obtain ⟨_, _, a3⟩ := rollWindow_fields cfg sc smp.series now now ss0
  obtain ⟨_, _, b3⟩ := escalate_fields cfg sc now
    { (rollWindow cfg sc smp.series now now ss0).1 with
      windowCount := satU32 ((rollWindow cfg sc smp.series now now ss0).1.windowCount + 1) }
  rw [b3]; simp only [a3]

/-- The flags `observe` attaches to the sample are `hotFlags` on that state. -/
theorem processSeries_flags (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) :
    let r := processSeries cfg sc now gc smp ss0
    r.flags = hotFlags cfg sc r.pre smp now r.pre.windowCount gc := rfl

end Plausibility
