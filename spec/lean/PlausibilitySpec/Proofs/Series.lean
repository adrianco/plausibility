import PlausibilitySpec.Proofs.Basic
/-!
# Per-series lemmas: what each part of the per-sample procedure does to the accounting

For a series `k`, each stage returns records that all belong to `k` and satisfy `RecOK`,
keeps the per-series invariant `SeriesOK`, and conserves `acct k out + pend`; the ladder adds
exactly one.
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

theorem length_pos_of_ne_nil {α : Type} {l : List α} (h : l ≠ []) : 1 ≤ l.length := by
  cases l with
  | nil => exact absurd rfl h
  | cons _ _ => simp

theorem runRecord_ok {k : UInt64} (cfg : Config V) (now : Int64) (x : Run V)
    (h : RunOK k x) : OutOK k [runRecord cfg now x] ∧ acct k [runRecord cfg now x] = x.count := by
  obtain ⟨hs, hc, hne, hb, hsum, hsub⟩ := h
  have hpos := length_pos_of_ne_nil hne
  refine ⟨?_, ?_⟩
  · intro r hr
    simp only [List.mem_singleton] at hr
    subst hr
    refine ⟨hs, ?_, ?_, ?_⟩
    · simp only [Record.weight, Record.members, runRecord, mkVerdict]; omega
    · exact fun m hm => subset_or_of_subset _ (hsub m hm)
    · exact ⟨hasFlag_or_of_left _ _ hsum, hb⟩
  · simp [acct, Record.series, runRecord, Record.weight, mkVerdict, hs]; omega

theorem summaryRecord_ok {k : UInt64} (cfg : Config V) (now : Int64) (x : Summary V)
    (h : SumOK k x) : OutOK k [summaryRecord cfg now x] ∧
      acct k [summaryRecord cfg now x] = x.count := by
  obtain ⟨hs, hc, hne, hb, hsum, hsub, hfold⟩ := h
  have hpos := length_pos_of_ne_nil hne
  refine ⟨?_, ?_⟩
  · intro r hr
    simp only [List.mem_singleton] at hr
    subst hr
    refine ⟨hs, ?_, ?_, ?_⟩
    · simp only [Record.weight, Record.members, summaryRecord, mkVerdict]; omega
    · exact fun m hm => subset_or_of_subset _ (hsub m hm)
    · exact ⟨hasFlag_or_of_left _ _ hsum, hc, hfold, hb⟩
  · simp [acct, Record.series, summaryRecord, Record.weight, mkVerdict, hs]; omega

/-! ## Stages and their composition -/

/-- Shape of a per-series stage: records for `k` satisfying `RecOK`, conservation with
increment `d`, and the invariant kept. -/
def StageOK (k : UInt64) (ss : SeriesState V) (r : SeriesState V × List (Record V)) (d : Nat) :
    Prop :=
  OutOK k r.2 ∧ acct k r.2 + r.1.pend = ss.pend + d ∧ SeriesOK k r.1

theorem StageOK.comp {k : UInt64} {ss : SeriesState V} {r1 r2 : SeriesState V × List (Record V)}
    {d1 d2 : Nat} (h1 : StageOK k ss r1 d1) (h2 : StageOK k r1.1 r2 d2) :
    StageOK k ss (r2.1, r1.2 ++ r2.2) (d1 + d2) := by
  obtain ⟨a1, a2, _⟩ := h1
  obtain ⟨b1, b2, b3⟩ := h2
  refine ⟨OutOK.append a1 b1, ?_, b3⟩
  simp only [acct_append]; omega

theorem StageOK.of_pend {k : UInt64} {ss ss' : SeriesState V}
    {r : SeriesState V × List (Record V)} {d : Nat} (h : StageOK k ss' r d)
    (e : ss'.pend = ss.pend) : StageOK k ss r d := ⟨h.1, e ▸ h.2.1, h.2.2⟩

theorem StageOK.nil {k : UInt64} {ss : SeriesState V} (h : SeriesOK k ss) :
    StageOK k ss (ss, []) 0 := ⟨OutOK.nil k, by simp, h⟩

/-- A stage that only changes fields outside the accounting (not pending or held). -/
theorem StageOK.same {k : UInt64} {ss ss' : SeriesState V} (h : SeriesOK k ss)
    (hp : ss'.pending = ss.pending) (hh : ss'.heldSuppressed = ss.heldSuppressed)
    (hf : ss'.heldFlags = ss.heldFlags) (hm : ss'.heldMembers = ss.heldMembers) :
    StageOK k ss (ss', []) 0 := by
  obtain ⟨h1, h2, h3, h4⟩ := h
  refine ⟨OutOK.nil k, by simp [SeriesState.pend, hp, hh], ?_, ?_, ?_, ?_⟩
  · rw [hp]; exact h1
  · rw [hm, hh]; exact h2
  · rw [hm, hf]; exact h3
  · rw [hh]; exact h4

/-! ## Flush of the pending record and of the held run -/

theorem flushPending_fst (cfg : Config V) (now : Int64) (ss : SeriesState V) :
    (flushPending cfg now ss).1 = { ss with pending := .none } := by
  unfold flushPending
  split
  · rename_i h; cases ss; simp_all
  · rfl
  · rfl

theorem flushPending_spec {k : UInt64} (cfg : Config V) (now : Int64) (ss : SeriesState V)
    (h : PendOK k ss.pending) :
    OutOK k (flushPending cfg now ss).2 ∧
      acct k (flushPending cfg now ss).2 = ss.pending.count := by
  unfold flushPending
  split
  · rename_i hp; simp [hp, Pending.count, OutOK.nil]
  · rename_i r hp; rw [hp] at h; simp only [hp, Pending.count]; exact runRecord_ok _ _ _ h
  · rename_i x hp; rw [hp] at h; simp only [hp, Pending.count]
    exact summaryRecord_ok _ _ _ h

theorem flushPending_stage {k : UInt64} (cfg : Config V) (now : Int64) (ss : SeriesState V)
    (h : SeriesOK k ss) : StageOK k ss (flushPending cfg now ss) 0 := by
  obtain ⟨h1, h2⟩ := flushPending_spec cfg now ss h.1
  refine ⟨h1, ?_, ?_⟩
  · rw [h2, flushPending_fst]; simp [SeriesState.pend, Pending.count]
  · rw [flushPending_fst]; exact ⟨trivial, h.2.1, h.2.2⟩

theorem heldRun_ok {k : UInt64} (ss : SeriesState V) (h : SeriesOK k ss)
    (hpos : ss.heldSuppressed > 0) : RunOK k (heldRun k ss) := by
  obtain ⟨_, hl, hsub, hb⟩ := h
  refine ⟨rfl, hl.symm, ?_, hb, hasFlag_or_self_right _ _ summarised_self, ?_⟩
  · intro hn; simp only [heldRun] at hn; rw [hn] at hl; simp at hl; omega
  · intro m hm; exact subset_or_of_subset _ (hsub m hm)

theorem emitHeld_stage {k : UInt64} (cfg : Config V) (now : Int64) (ss : SeriesState V)
    (h : SeriesOK k ss) : StageOK k ss (emitHeld cfg now k ss) 0 := by
  unfold emitHeld
  split
  · rename_i hpos
    obtain ⟨o1, o2⟩ := runRecord_ok cfg now _ (heldRun_ok ss h hpos)
    refine ⟨o1, ?_, ⟨h.1, rfl, fun m hm => (by cases hm), Nat.zero_le _⟩⟩
    rw [o2]; simp [SeriesState.pend, heldRun]; omega
  · exact StageOK.nil h

theorem emitHeld_fst_core (cfg : Config V) (now : Int64) (k : UInt64) (ss : SeriesState V) :
    (emitHeld cfg now k ss).1.pending = ss.pending ∧
    (emitHeld cfg now k ss).1.rung = ss.rung ∧
    (emitHeld cfg now k ss).1.windowCount = ss.windowCount := by
  unfold emitHeld; split <;> simp

theorem setRung_core (ss : SeriesState V) (r : Rung) :
    (setRung ss r).pending = ss.pending ∧ (setRung ss r).heldSuppressed = ss.heldSuppressed ∧
    (setRung ss r).heldFlags = ss.heldFlags ∧ (setRung ss r).heldMembers = ss.heldMembers ∧
    (setRung ss r).windowCount = ss.windowCount := by
  unfold setRung; split <;> simp

theorem setRung_stage {k : UInt64} (ss : SeriesState V) (r : Rung) (h : SeriesOK k ss) :
    StageOK k ss (setRung ss r, []) 0 := by
  obtain ⟨a, b, c, d, _⟩ := setRung_core ss r
  exact StageOK.same h a b c d

/-! ## Windows and rungs -/

theorem leaveSample_stage {k : UInt64} (cfg : Config V) (now : Int64) (b : Bool)
    (ss : SeriesState V) (h : SeriesOK k ss) : StageOK k ss (leaveSample cfg now k b ss) 0 := by
  unfold leaveSample
  split
  · exact emitHeld_stage cfg now ss h
  · exact StageOK.nil h

theorem rollWindow_stage {k : UInt64} (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64)
    (ss : SeriesState V) (h : SeriesOK k ss) :
    StageOK k ss (rollWindow cfg sc k now arr ss) 0 := by
  unfold rollWindow
  split
  · dsimp only
    generalize hs1 : ({ ss with prevWindowCount := _, windowCount := 0, windowStartNs := _ } :
      SeriesState V) = ss1
    have h0 : StageOK k ss (ss1, []) 0 := by
      rw [← hs1]; exact StageOK.same h rfl rfl rfl rfl
    have h1 := flushPending_stage cfg now ss1 h0.2.2
    generalize flushPending cfg now ss1 = r1 at h1
    generalize Rung.max _ _ = nr
    have h2 := setRung_stage r1.1 nr h1.2.2
    have h3 := leaveSample_stage cfg now (decide (r1.1.rung = .sample)) _ h2.2.2
    have := (h0.comp h1).comp (h2.comp h3)
    simpa using this
  · exact StageOK.nil h

theorem escalate_stage {k : UInt64} (cfg : Config V) (sc : SeriesConfig V) (now : Int64)
    (ss : SeriesState V) (h : SeriesOK k ss) :
    StageOK k ss (escalate cfg sc now ss) 0 := by
  unfold escalate
  dsimp only
  split
  · have h1 := flushPending_stage cfg now ss h
    have h2 := setRung_stage (flushPending cfg now ss).1 (target sc.budget ss.windowCount) h1.2.2
    simpa using h1.comp h2
  · exact StageOK.nil h

/-! ## The ladder -/

theorem foldSum_snoc (vs : List V) (v : V) :
    foldSum (vs ++ [v]) = if isNaN v then foldSum vs else add (foldSum vs) v := by
  unfold foldSum
  by_cases h : isNaN v <;> simp [h, List.filter_append, List.foldl_append]

theorem memberValues_cons (m : Member V) (ms : List (Member V)) :
    memberValues (m :: ms) = memberValues ms ++ [m.sample.value] := by
  simp [memberValues]

theorem Run.start_ok (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat) (rung : Rung) :
    RunOK smp.series (Run.start smp arr flags lag rung) := by
  refine ⟨rfl, rfl, by simp [Run.start], by simp [Run.start, U32_MAX], ?_, ?_⟩
  · simp only [Run.start]; exact hasFlag_or_self_right flags _ summarised_self
  · intro m hm; simp [Run.start] at hm; subst hm; exact subset_or_left _ _

theorem Run.extend_ok {k : UInt64} (r : Run V) (smp : Sample V) (arr : Int64) (flags : Flags)
    (lag : Nat) (h : RunOK k r) (hlt : r.count < U32_MAX) :
    RunOK k (r.extend smp arr flags lag) := by
  obtain ⟨hs, hc, _, _, hsum, hsub⟩ := h
  refine ⟨hs, by simp [Run.extend, hc], by simp [Run.extend], by simp [Run.extend]; omega, ?_, ?_⟩
  · exact hasFlag_or_of_left _ _ hsum
  · intro m hm
    simp only [Run.extend, List.mem_cons] at hm
    rcases hm with hm | hm
    · subst hm; exact subset_or_right _ _
    · exact subset_or_of_subset _ (hsub m hm)

theorem Summary.add_ok {k : UInt64} (x : Summary V) (smp : Sample V) (arr : Int64)
    (flags : Flags) (lag : Nat) (hs : x.series = k) (hc : x.count = x.members.length)
    (hlt : x.count < U32_MAX) (hsum : hasFlag x.flags Flag.SUMMARISED)
    (hsub : ∀ m ∈ x.members, Flags.subset m.flags x.flags)
    (hfold : x.sum = foldSum (memberValues x.members)) :
    SumOK k (x.add smp arr flags lag) := by
  refine ⟨hs, by simp [Summary.add, hc], by simp [Summary.add], by simp [Summary.add]; omega,
    ?_, ?_, ?_⟩
  · exact hasFlag_or_of_left _ _ hsum
  · intro m hm
    simp only [Summary.add, List.mem_cons] at hm
    rcases hm with hm | hm
    · subst hm; exact subset_or_right _ _
    · exact subset_or_of_subset _ (hsub m hm)
  · simp only [Summary.add, memberValues_cons, foldSum_snoc, hfold]

theorem Summary.empty_add_ok (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat)
    (rung : Rung) :
    SumOK smp.series ((Summary.empty smp.series arr rung).add smp arr flags lag) :=
  Summary.add_ok _ _ _ _ _ rfl rfl (by simp [Summary.empty, U32_MAX])
    (by simp only [Summary.empty]; decide)
    (by simp [Summary.empty]) (by simp [Summary.empty, memberValues, foldSum])

theorem emitSample_stage (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (smp : Sample V)
    (flags : Flags) (kept : Bool) (lag : Nat) (ss : SeriesState V)
    (h : SeriesOK smp.series ss) :
    StageOK smp.series ss (emitSample cfg sc now smp flags kept lag ss) 1 := by
  obtain ⟨hp, hl, hsub, _⟩ := h
  refine ⟨?_, ?_, ⟨hp, rfl, fun m hm => (by cases hm), Nat.zero_le _⟩⟩
  · intro r hr
    simp only [emitSample, List.mem_singleton] at hr
    subst hr
    refine ⟨rfl, ?_, ?_, trivial⟩
    · simp [Record.weight, Record.members, sampleRecord, mkVerdict, hl]; omega
    · intro m hm
      simp only [Record.members, sampleRecord, mkVerdict, List.mem_cons] at hm ⊢
      rcases hm with hm | hm
      · subst hm; exact subset_or_of_subset _ (subset_or_left _ _)
      · exact subset_or_of_subset _ (subset_trans (hsub m hm) (subset_or_right _ _))
  · simp [emitSample, acct, sampleRecord, Record.series, Record.weight, mkVerdict,
      SeriesState.pend]
    omega

theorem holdSample_stage (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat)
    (ss : SeriesState V) (h : SeriesOK smp.series ss) (hlt : ss.heldSuppressed < U32_MAX) :
    StageOK smp.series ss (holdSample smp arr flags lag ss, []) 1 := by
  obtain ⟨hp, hl, hsub, _⟩ := h
  refine ⟨OutOK.nil _, ?_, hp, ?_, ?_, ?_⟩
  · simp [holdSample, SeriesState.pend]; omega
  · simp [holdSample, hl]
  · intro m hm
    simp only [holdSample, List.mem_cons] at hm
    rcases hm with hm | hm
    · subst hm; exact subset_or_right _ _
    · exact subset_or_of_subset _ (hsub m hm)
  · simp only [holdSample]; omega

/-- Revision 4: before a drop that would saturate `held_suppressed`, the held run is emitted;
so the count stays a `u32` and accounting stays exact. -/
theorem drop_stage (cfg : Config V) (now arr : Int64) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) (h : SeriesOK smp.series ss) :
    StageOK smp.series ss
      (holdSample smp arr flags lag
        (if ss.heldSuppressed ≥ U32_MAX then emitHeld cfg now smp.series ss else (ss, [])).1,
       (if ss.heldSuppressed ≥ U32_MAX then emitHeld cfg now smp.series ss else (ss, [])).2) 1 := by
  split
  · rename_i hge
    have e := emitHeld_stage cfg now ss h
    have hz : (emitHeld cfg now smp.series ss).1.heldSuppressed = 0 := by
      unfold emitHeld; rw [ite_eq_left (by unfold U32_MAX at hge; omega)]
    have d := holdSample_stage smp arr flags lag _ e.2.2 (by rw [hz]; decide)
    simpa using e.comp d
  · rename_i hlt
    exact holdSample_stage smp arr flags lag ss h (by omega)

theorem startRun_stage (cfg : Config V) (now arr : Int64) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) (h : SeriesOK smp.series ss) :
    StageOK smp.series ss (startRun cfg now arr smp flags lag ss) 1 := by
  obtain ⟨h1, h2⟩ := flushPending_spec cfg now ss h.1
  refine ⟨h1, ?_, Run.start_ok smp arr flags lag ss.rung, ?_, ?_⟩
  · simp only [startRun, h2, flushPending_fst, SeriesState.pend, Pending.count, Run.start]
    omega
  · simp only [startRun, flushPending_fst]; exact h.2.1
  · simp only [startRun, flushPending_fst]; exact h.2.2

theorem startSummary_stage (cfg : Config V) (now arr : Int64) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) (h : SeriesOK smp.series ss) :
    StageOK smp.series ss (startSummary cfg now arr smp flags lag ss) 1 := by
  obtain ⟨h1, h2⟩ := flushPending_spec cfg now ss h.1
  refine ⟨h1, ?_, Summary.empty_add_ok smp arr flags lag ss.rung, ?_, ?_⟩
  · simp only [startSummary, h2, flushPending_fst, SeriesState.pend, Pending.count, Summary.add,
      Summary.empty]
    omega
  · simp only [startSummary, flushPending_fst]; exact h.2.1
  · simp only [startSummary, flushPending_fst]; exact h.2.2

/-- Section 10 (2), per series: the ladder accounts for the sample exactly once. -/
theorem ladder_stage (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64) (smp : Sample V)
    (flags : Flags) (lag : Nat) (ss : SeriesState V) (h : SeriesOK smp.series ss) :
    StageOK smp.series ss (ladder cfg sc now arr smp flags lag ss) 1 := by
  unfold ladder
  split
  · exact emitSample_stage cfg sc now smp flags false lag ss h
  · split
    · rename_i r hp
      split
      · rename_i hb
        simp only [Bool.and_eq_true, decide_eq_true_eq] at hb
        obtain ⟨hp0, hl, hsub⟩ := h
        rw [hp] at hp0
        refine ⟨OutOK.nil _, ?_, Run.extend_ok r smp arr flags lag hp0 hb.2, hl, hsub⟩
        simp [SeriesState.pend, Pending.count, hp, Run.extend]; omega
      · exact startRun_stage cfg now arr smp flags lag ss h
    · exact startRun_stage cfg now arr smp flags lag ss h
  · split
    · rename_i x hp
      split
      · rename_i hlt
        simp only [decide_eq_true_eq] at hlt
        obtain ⟨hp0, hl, hsub⟩ := h
        rw [hp] at hp0
        obtain ⟨hs, hc, _, _, hsum, hsub', hfold⟩ := hp0
        refine ⟨OutOK.nil _, ?_,
          Summary.add_ok x smp arr flags lag hs hc hlt hsum hsub' hfold, hl, hsub⟩
        simp [SeriesState.pend, Pending.count, hp, Summary.add]; omega
      · exact startSummary_stage cfg now arr smp flags lag ss h
    · exact startSummary_stage cfg now arr smp flags lag ss h
  · dsimp only
    have h' : SeriesOK smp.series
        { ss with sampleCounter := (ss.sampleCounter + 1) % 4294967296 } :=
      h
    split
    · exact (emitSample_stage cfg sc now smp flags true lag _ h').of_pend rfl
    · exact (drop_stage cfg now arr smp flags lag _ h').of_pend rfl

/-- The whole per-series step: conservation with increment one (fail-open, per series). -/
theorem processSeries_stage (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) (h : SeriesOK smp.series ss0) :
    let r := processSeries cfg sc now gc smp ss0
    OutOK smp.series r.out ∧ acct smp.series r.out + r.ss.pend = ss0.pend + 1 ∧
      SeriesOK smp.series r.ss := by
  simp only [processSeries]
  have a := rollWindow_stage cfg sc now now ss0 h
  generalize rollWindow cfg sc smp.series now now ss0 = r1 at a
  have a' : StageOK smp.series r1.1
      ({ r1.1 with windowCount := satU32 (r1.1.windowCount + 1) }, []) 0 :=
    StageOK.same a.2.2 rfl rfl rfl rfl
  have b := escalate_stage cfg sc now _ a'.2.2
  generalize escalate cfg sc now { r1.1 with windowCount := satU32 (r1.1.windowCount + 1) } = r3
    at b
  generalize hu : updateState sc r3.1 smp now _ _ = ss4
  have c : StageOK smp.series r3.1 (ss4, []) 0 := by
    rw [← hu]; exact StageOK.same b.2.2 rfl rfl rfl rfl
  have d := ladder_stage cfg sc now now smp
    (hotFlags cfg sc r3.1 smp now r3.1.windowCount gc) (lagMs (satSub now smp.eventNs)) ss4 c.2.2
  have := ((a.comp a').comp b).comp (c.comp d)
  simp only [List.append_nil, Nat.add_zero, Nat.zero_add] at this
  exact ⟨this.1, this.2.1, this.2.2⟩

end Plausibility
