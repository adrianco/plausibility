import PlausibilitySpec.Proofs.Accounting
import PlausibilitySpec.Proofs.FlagSoundness
/-!
# Revision 6: counter epochs, `retire` and configuration classes

The section 10 theorems (`accounting`, `fail_open`, `no_hidden_hazards`, `summary_exact`, the
`*_iff` flag theorems) are already stated over every revision-6 input: any event stream
(including `retire`), any sample (`startNs`, `cls`), any `SeriesConfig` (so whichever entry
`Config.resolve` picks). This file adds statements that pin down the revision-6 behaviour
itself, so that it is not covered only by generality:

* 2.3: `Config.resolve` picks the series entry, else the class entry, else the default.
* 6.1a, 6.2, 6.4, 6.8.3: a counter decrease across a declared restart is not `OVERFLOW` and a
  sequence restart across it is not `OUT_OF_ORDER`; without a restart the decrease is
  `OVERFLOW`; an older epoch is `OUT_OF_ORDER`; a restart resets `last_seq` and
  `last_start_ns`.
* 2.2a: `retire` emits no `Missing`, only records of the retired series; deletes its state and
  leaves every other series untouched; retiring an unknown series does nothing; a later
  sample with the same id is checked against a fresh series state.
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps Spec

/-! ## 2.3 Configuration classes -/

theorem resolve_series (c : Config V) (s : UInt64) (cls : Nat) (sc : SeriesConfig V)
    (h : c.overrides[s]? = some sc) : c.resolve s cls = sc := by
  simp [Config.resolve, h]

theorem resolve_class (c : Config V) (s : UInt64) (cls : Nat) (sc : SeriesConfig V)
    (h : c.overrides[s]? = none) (hc : c.classes[cls]? = some sc) : c.resolve s cls = sc := by
  simp [Config.resolve, h, Std.HashMap.getD_eq_getD_getElem?, hc]

theorem resolve_default (c : Config V) (s : UInt64) (cls : Nat)
    (h : c.overrides[s]? = none) (hc : c.classes[cls]? = none) : c.resolve s cls = c.default := by
  simp [Config.resolve, h, Std.HashMap.getD_eq_getD_getElem?, hc]

/-- `observe` checks every sample of a known series against the configuration resolved for that
sample's own id and class (section 2.3: resolved for each sample, not once per series). -/
theorem observeSeries_resolved (cfg : Config V) (st : State V) (smp : Sample V)
    (ss : SeriesState V) :
    (observeSeries cfg st smp ss).2 =
      (processSeries cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
        (rollGlobal cfg st).globalWindowCount smp ss).out := rfl

/-! ## 6.1a, 6.2, 6.4: counter epochs -/

section
variable (cfg : Config V) (sc : SeriesConfig V) (pre : SeriesState V) (smp : Sample V)
  (arr : Int64) (wc gc : Nat)

/-- A counter that decreases across a declared restart (`epoch_change`) is not `OVERFLOW`,
provided the value itself is in range (not above `max`, not infinite, not negative). This is
the case where the Go port diverged. -/
theorem epoch_change_no_overflow (_hk : sc.kind = .counter) (he : EpochChange pre smp)
    (hmax : lt sc.max smp.value = false) (hinf : isInf smp.value = false)
    (hneg : lt smp.value zero = false) :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OVERFLOW = false := by
  have h := overflow_iff cfg sc pre smp arr wc gc
  cases hf : hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OVERFLOW
  · rfl
  · exfalso
    have := h.mp hf
    simp only [OverflowCond] at this
    rcases this with h1 | h1 | h1 | h1 | h1
    · simp_all
    · simp_all
    · simp_all
    · exact h1.2.2.2.2 he
    · simp_all

/-- Without a declared restart, a counter decrease that is not out of order is `OVERFLOW`
(reset or wrap), whatever `start_ns` says. -/
theorem counter_decrease_overflow (hk : sc.kind = .counter) (hv : pre.hasValue = true)
    (hlt : lt smp.value pre.lastValue = true) (hooo : ¬ OutOfOrderCond pre smp)
    (he : ¬ EpochChange pre smp) :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OVERFLOW = true :=
  (overflow_iff cfg sc pre smp arr wc gc).mpr (Or.inr (Or.inr (Or.inr (Or.inl
    ⟨hk, hv, hlt, hooo, he⟩))))

/-- Across a declared restart the sequence number may start again: a lower `seq` is not
`OUT_OF_ORDER` unless the event time goes backwards or the sample is an exact duplicate. -/
theorem epoch_change_seq_not_ooo (he : EpochChange pre smp)
    (ht : ¬ smp.eventNs < pre.lastEventNs)
    (hd : ¬ (smp.eventNs = pre.lastEventNs ∧ pre.hasValue = true ∧
      bitsEq smp.value pre.lastValue = true)) :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OUT_OF_ORDER = false := by
  cases hf : hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OUT_OF_ORDER
  · rfl
  · exfalso
    have := (outOfOrder_iff cfg sc pre smp arr wc gc).mp hf
    rcases this with h1 | h1 | h1 | h1
    · exact h1.2.2.2 he
    · obtain ⟨_, _, a⟩ := he; obtain ⟨_, _, b⟩ := h1
      exact Int64.lt_irrefl (Int64.lt_trans a b)
    · exact ht h1
    · exact hd h1

/-- A sample from an older counter epoch is `OUT_OF_ORDER`. -/
theorem old_epoch_ooo (ho : OldEpoch pre smp) :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OUT_OF_ORDER = true :=
  (outOfOrder_iff cfg sc pre smp arr wc gc).mpr (Or.inr (Or.inl ho))

/-- ...and so a counter decrease from an older epoch is not `OVERFLOW` (the value being in
range): a held-back sample is out of order, not overflowed. -/
theorem old_epoch_no_overflow (_hk : sc.kind = .counter) (ho : OldEpoch pre smp)
    (hmax : lt sc.max smp.value = false) (hinf : isInf smp.value = false)
    (hneg : lt smp.value zero = false) :
    hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OVERFLOW = false := by
  cases hf : hasFlag (hotFlags cfg sc pre smp arr wc gc) Flag.OVERFLOW
  · rfl
  · exfalso
    have := (overflow_iff cfg sc pre smp arr wc gc).mp hf
    simp only [OverflowCond] at this
    rcases this with h1 | h1 | h1 | h1 | h1
    · simp_all
    · simp_all
    · simp_all
    · exact h1.2.2.2.1 (Or.inr (Or.inl ho))
    · simp_all

end

/-! ## 6.8 step 3: a restart resets `last_seq` and `last_start_ns` -/

theorem ladder_epochFields (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64)
    (smp : Sample V) (flags : Flags) (lag : Nat) (ss : SeriesState V) :
    (ladder cfg sc now arr smp flags lag ss).1.lastSeq = ss.lastSeq ∧
    (ladder cfg sc now arr smp flags lag ss).1.lastStartNs = ss.lastStartNs := by
  unfold ladder
  split
  · simp [emitSample]
  · split
    · split <;> simp [startRun, flushPending_fst]
    · simp [startRun, flushPending_fst]
  · split
    · split <;> simp [startSummary, flushPending_fst]
    · simp [startSummary, flushPending_fst]
  · dsimp only
    split
    · simp [emitSample]
    · split <;> simp [holdSample, emitHeld] <;> split <;> simp

/-- After a sample that is not `OUT_OF_ORDER` and declares a restart, the series' `last_seq`
is the sample's `seq` (possibly `0`) and `last_start_ns` its `start_ns`. -/
theorem epoch_change_resets (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V)
    (he : EpochChange (processSeries cfg sc now gc smp ss0).pre smp)
    (hooo : hasFlag (processSeries cfg sc now gc smp ss0).flags Flag.OUT_OF_ORDER = false) :
    (processSeries cfg sc now gc smp ss0).ss.lastSeq = smp.seq ∧
    (processSeries cfg sc now gc smp ss0).ss.lastStartNs = smp.startNs := by
  have hb : epochChangeB (processSeries cfg sc now gc smp ss0).pre smp = true := by
    obtain ⟨a, b, c⟩ := he
    simp [epochChangeB, a, b, c]
  have hs : smp.startNs ≠ 0 := he.1
  revert hb hooo hs
  simp only [processSeries]
  intro hb hooo hs
  rw [(ladder_epochFields ..).1, (ladder_epochFields ..).2]
  simp [updateState, hooo, hb, hs]

/-! ## 2.2a Retire -/

/-- Retiring an unknown series does nothing. -/
theorem retire_unknown (cfg : Config V) (st : State V) (k : UInt64) (h : st.table[k]? = none) :
    retire cfg st k = (st, []) := by
  simp [retire, h]

/-- `retire` deletes the series' state and changes no other series' state. -/
theorem retire_table (cfg : Config V) (st : State V) (k s : UInt64) :
    (retire cfg st k).1.table[s]? = if k = s then none else st.table[s]? := by
  unfold retire
  split
  · rename_i hnone
    by_cases hk : k = s
    · subst hk; simp [hnone]
    · simp [hk]
  · simp only [getElem?_erase_eq]

/-- `retire` emits no `Missing` record, and every record it emits is the retired series'
pending run or summary or its held run. -/
theorem retire_out (cfg : Config V) (st : State V) (k : UInt64) (h : Inv st) :
    ∀ r ∈ (retire cfg st k).2, r.series = k ∧
      match r.body with
      | .run _ => True
      | .summary _ => True
      | _ => False := by
  unfold retire
  split
  · intro r hr; cases hr
  · rename_i ss _
    dsimp only
    intro r hr
    rcases List.mem_append.mp hr with hr | hr
    · unfold flushPending at hr
      split at hr
      · cases hr
      · rename_i x hx
        simp only [List.mem_singleton] at hr; subst hr
        have h1 : PendOK k ss.pending := (h k ss (by assumption)).1
        rw [hx] at h1
        exact ⟨h1.1, trivial⟩
      · rename_i x hx
        simp only [List.mem_singleton] at hr; subst hr
        have h1 : PendOK k ss.pending := (h k ss (by assumption)).1
        rw [hx] at h1
        exact ⟨h1.1, trivial⟩
    · unfold emitHeld at hr
      split at hr
      · simp only [List.mem_singleton] at hr; subst hr
        exact ⟨rfl, trivial⟩
      · cases hr

/-- Staleness never creates a series. -/
theorem fireOne_none (cfg : Config V) (st : State V) (s k : UInt64)
    (h : st.table[k]? = none) : (fireOne cfg st s).1.table[k]? = none := by
  unfold fireOne
  split
  · exact h
  · rename_i ss hss
    dsimp only
    split
    · dsimp only
      rw [getElem?_insert_eq]
      have : s ≠ k := by intro e; subst e; rw [h] at hss; cases hss
      simp [this, h]
    · exact h

theorem forEachSeries_none (f : State V → UInt64 → State V × List (Record V)) (k : UInt64)
    (hf : ∀ st s, st.table[k]? = none → (f st s).1.table[k]? = none) :
    ∀ (l : List UInt64) (st : State V), st.table[k]? = none →
      (forEachSeries f st l).1.table[k]? = none
  | [], _, h => h
  | s :: rest, st, h => forEachSeries_none f k hf rest _ (hf st s h)

theorem fireStaleness_none (cfg : Config V) (st : State V) (k : UInt64)
    (h : st.table[k]? = none) : (fireStaleness cfg st).1.table[k]? = none := by
  unfold fireStaleness
  have hf := fun st s h => fireOne_none (V := V) cfg st s k h
  split
  · exact forEachSeries_none _ k hf _ _ h
  · split
    · split
      · exact forEachSeries_none _ k hf _ _ h
      · exact h
    · exact h

/-- `clusterRetire` (revision 7) only ever removes the state of the sample's own id. -/
theorem clusterRetire_table (cfg : Config V) (st : State V) (smp : Sample V) (k : UInt64) :
    (clusterRetire cfg st smp).1.table[k]? =
      if cfg.rep smp.series ≠ smp.series ∧ smp.series = k then none else st.table[k]? := by
  unfold clusterRetire
  split
  · rename_i h; simp [h]
  · rename_i h; rw [retire_table]; simp [h]

/-- A sample whose effective series (revision 7: the representative of its id) has no state
(never seen, or retired) either is passed `UNCHECKED` at the cardinality cap, leaving no state,
or creates a **fresh** series: the state it leaves is `processSeries` applied to `initSeries` for
the configuration resolved for the keyed sample. Nothing of a retired series' state (last value,
sequence number, epoch, counts, rung) survives. Without clusters the effective series is the
sample's own (`keyed_of_noClusters`). -/
theorem observe_fresh (cfg : Config V) (st : State V) (smp : Sample V)
    (h : st.table[cfg.rep smp.series]? = none) :
    (observe cfg st smp).1.table[cfg.rep smp.series]? = none ∨
      ∃ now gc, (observe cfg st smp).1.table[cfg.rep smp.series]? =
        some (processSeries cfg (cfg.resolve (cfg.rep smp.series) smp.cls) now gc
          (smp.keyed cfg) (initSeries (cfg.resolve (cfg.rep smp.series) smp.cls) now)).ss := by
  unfold observe
  dsimp only
  have h0 := fireStaleness_none cfg { st with now := max st.now smp.arrivalNs }
    (cfg.rep smp.series) h
  generalize fireStaleness cfg { st with now := max st.now smp.arrivalNs } = r at h0 ⊢
  have h1 : (clusterRetire cfg r.1 smp).1.table[cfg.rep smp.series]? = none := by
    rw [clusterRetire_table]; split
    · rfl
    · exact h0
  generalize clusterRetire cfg r.1 smp = r1 at h1 ⊢
  unfold observeRest
  have hk : (smp.keyed cfg).series = cfg.rep smp.series := rfl
  rw [hk, h1]
  dsimp only
  split
  · left; exact h1
  · right
    refine ⟨r1.1.now, (rollGlobal cfg r1.1).globalWindowCount, ?_⟩
    unfold observeSeries
    dsimp only
    rw [getElem?_insert_eq]
    have : (rollGlobal cfg r1.1).now = r1.1.now := by
      unfold rollGlobal; dsimp only; split <;> rfl
    have hc : (smp.keyed cfg).cls = smp.cls := rfl
    simp [this, hk, hc]

/-- **Retire then reuse (2.2a).** After `retire` of a sample's effective series `k`, the next
sample for `k` (revision 7: or for any member of its cluster) is checked as a new series: it is
passed `UNCHECKED` at the cap or starts from `initSeries`. -/
theorem retire_then_fresh (cfg cfg' : Config V) (st : State V) (smp : Sample V) :
    let st1 := (retire cfg st (cfg'.rep smp.series)).1
    (observe cfg' st1 smp).1.table[cfg'.rep smp.series]? = none ∨
      ∃ now gc, (observe cfg' st1 smp).1.table[cfg'.rep smp.series]? =
        some (processSeries cfg' (cfg'.resolve (cfg'.rep smp.series) smp.cls) now gc
          (smp.keyed cfg') (initSeries (cfg'.resolve (cfg'.rep smp.series) smp.cls) now)).ss :=
  observe_fresh cfg' _ smp (by rw [retire_table]; simp)

/-- Revision 7, lazy retire: after a sample whose id `s` has another representative in the table
in force, `s` itself holds no state; whatever it held was emitted (`clusterRetire_ok`). -/
theorem observe_member_retired (cfg : Config V) (st : State V) (smp : Sample V)
    (h : cfg.rep smp.series ≠ smp.series) :
    (observe cfg st smp).1.table[smp.series]? = none := by
  unfold observe
  dsimp only
  generalize fireStaleness cfg { st with now := max st.now smp.arrivalNs } = r
  have h1 : (clusterRetire cfg r.1 smp).1.table[smp.series]? = none := by
    rw [clusterRetire_table]; simp [h]
  generalize clusterRetire cfg r.1 smp = r1 at h1 ⊢
  unfold observeRest
  have hk : (smp.keyed cfg).series = cfg.rep smp.series := rfl
  rw [hk]
  split
  · split
    · exact h1
    · unfold observeSeries; dsimp only
      rw [getElem?_insert_eq]; simp [hk, h, h1, rollGlobal_table]
  · unfold observeSeries; dsimp only
    rw [getElem?_insert_eq]; simp [hk, h, h1, rollGlobal_table]

/-- After `retire k` in any stream, nothing is pending for `k` and its state is gone. -/
theorem retire_frees (b : Bool) (cfg : Config V) (evs : List (Event V)) (k : UInt64) :
    let r := runEvents (cfg, State.init b) (evs ++ [.retire k])
    r.1.2.table[k]? = none ∧ r.1.2.pend k = 0 := by
  rw [runEvents_append]
  simp only [runEvents, step, List.append_nil]
  refine ⟨by rw [retire_table]; simp, ?_⟩
  obtain ⟨hinv, _, _⟩ := runEvents_ok evs (cfg, State.init b) (init_inv b)
  exact (retire_ok _ _ k hinv).2

end Plausibility
