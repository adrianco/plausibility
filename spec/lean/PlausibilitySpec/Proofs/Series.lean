import PlausibilitySpec.Proofs.Basic
/-!
# Per-series lemmas: what each part of the per-sample procedure does to the accounting

For a series `k`, each stage returns records that all belong to `k` and satisfy `RecOK`, and
conserves `acct k out + pend`; the ladder adds exactly one.
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

theorem RunOK.count_pos {k : UInt64} {x : Run V} (h : RunOK k x) : 1 ≤ x.count := by
  obtain ⟨_, hc, hne, _⟩ := h
  cases hm : x.members with
  | nil => exact absurd hm hne
  | cons _ _ => simp [hc, hm]

theorem SumOK.count_pos {k : UInt64} {x : Summary V} (h : SumOK k x) : 1 ≤ x.count := by
  obtain ⟨_, hc, hne, _⟩ := h
  cases hm : x.members with
  | nil => exact absurd hm hne
  | cons _ _ => simp [hc, hm]

theorem runRecord_ok {k : UInt64} (cfg : Config V) (now : Int) (rung : Rung) (x : Run V)
    (h : RunOK k x) : OutOK k [runRecord cfg now rung x] ∧
      acct k [runRecord cfg now rung x] = x.count := by
  have hpos := h.count_pos
  obtain ⟨hs, _, _, hsum, hsub⟩ := h
  refine ⟨?_, ?_⟩
  · intro r hr
    simp only [List.mem_singleton] at hr
    subst hr
    refine ⟨hs, ?_⟩
    simp only [RecOK, runRecord, mkVerdict]
    exact ⟨hasFlag_or_of_left _ _ hsum, fun m hm => subset_or_of_subset _ (hsub m hm)⟩
  · simp [acct, Record.series, runRecord, Record.weight, mkVerdict, hs]; omega

theorem summaryRecord_ok {k : UInt64} (cfg : Config V) (now : Int) (rung : Rung)
    (x : Summary V) (h : SumOK k x) : OutOK k [summaryRecord cfg now rung x] ∧
      acct k [summaryRecord cfg now rung x] = x.count := by
  have hpos := h.count_pos
  obtain ⟨hs, hc, _, hsum, hsub, hfold⟩ := h
  refine ⟨?_, ?_⟩
  · intro r hr
    simp only [List.mem_singleton] at hr
    subst hr
    refine ⟨hs, ?_⟩
    simp only [RecOK, summaryRecord, mkVerdict]
    exact ⟨hasFlag_or_of_left _ _ hsum, fun m hm => subset_or_of_subset _ (hsub m hm), hc, hfold⟩
  · simp [acct, Record.series, summaryRecord, Record.weight, mkVerdict, hs]; omega

/-! ## Flush of the pending record -/

theorem flushPending_fst (cfg : Config V) (now : Int) (ss : SeriesState V) :
    (flushPending cfg now ss).1 = { ss with pending := .none } := by
  unfold flushPending
  split
  · rename_i h; cases ss; simp_all
  · rfl
  · rfl

theorem flushPending_spec {k : UInt64} (cfg : Config V) (now : Int) (ss : SeriesState V)
    (h : PendOK k ss.pending) :
    OutOK k (flushPending cfg now ss).2 ∧
      acct k (flushPending cfg now ss).2 = ss.pending.count := by
  unfold flushPending
  split
  · rename_i hp; simp [hp, Pending.count, OutOK.nil]
  · rename_i r hp; rw [hp] at h; simp only [hp, Pending.count]; exact runRecord_ok _ _ _ _ h
  · rename_i x hp; rw [hp] at h; simp only [hp, Pending.count]
    exact summaryRecord_ok _ _ _ _ h

/-- Shape of a per-series stage: records for `k` satisfying `RecOK`, conservation with
increment `d`, and the invariant kept. -/
def StageOK (k : UInt64) (ss : SeriesState V) (r : SeriesState V × List (Record V)) (d : Nat) :
    Prop :=
  OutOK k r.2 ∧ acct k r.2 + r.1.pend = ss.pend + d ∧ PendOK k r.1.pending

theorem flushPending_stage {k : UInt64} (cfg : Config V) (now : Int) (ss : SeriesState V)
    (h : PendOK k ss.pending) : StageOK k ss (flushPending cfg now ss) 0 := by
  obtain ⟨h1, h2⟩ := flushPending_spec cfg now ss h
  refine ⟨h1, ?_, ?_⟩
  · rw [h2, flushPending_fst]; simp [SeriesState.pend, Pending.count]
  · rw [flushPending_fst]; trivial

theorem rollWindow_stage {k : UInt64} (cfg : Config V) (sc : SeriesConfig V) (now arr : Int)
    (ss : SeriesState V) (h : PendOK k ss.pending) :
    StageOK k ss (rollWindow cfg sc now arr ss) 0 := by
  unfold rollWindow
  split
  · exact flushPending_stage (k := k) cfg now _ h
  · exact ⟨OutOK.nil k, by simp, h⟩

theorem escalate_stage {k : UInt64} (cfg : Config V) (sc : SeriesConfig V) (now : Int)
    (ss : SeriesState V) (h : PendOK k ss.pending) :
    StageOK k ss (escalate cfg sc now ss) 0 := by
  unfold escalate
  dsimp only
  split
  · obtain ⟨h1, h2, h3⟩ := flushPending_stage (k := k) cfg now ss h
    exact ⟨h1, h2, h3⟩
  · exact ⟨OutOK.nil k, by simp, h⟩

/-! ## The ladder -/

theorem foldSum_snoc (vs : List V) (v : V) :
    foldSum (vs ++ [v]) = if isNaN v then foldSum vs else add (foldSum vs) v := by
  unfold foldSum
  by_cases h : isNaN v <;> simp [h, List.filter_append, List.foldl_append]

theorem memberValues_cons (m : Member V) (ms : List (Member V)) :
    memberValues (m :: ms) = memberValues ms ++ [m.sample.value] := by
  simp [memberValues]

theorem Run.start_ok (smp : Sample V) (arr : Int) (flags : Flags) (lag : Nat) :
    RunOK smp.series (Run.start smp arr flags lag) := by
  refine ⟨rfl, rfl, by simp [Run.start], ?_, ?_⟩
  · simp only [Run.start]; exact hasFlag_or_self_right flags _ summarised_self
  · intro m hm; simp [Run.start] at hm; subst hm; exact subset_or_left _ _

theorem Run.extend_ok {k : UInt64} (r : Run V) (smp : Sample V) (arr : Int) (flags : Flags)
    (lag : Nat) (h : RunOK k r) : RunOK k (r.extend smp arr flags lag) := by
  obtain ⟨hs, hc, _, hsum, hsub⟩ := h
  refine ⟨hs, by simp [Run.extend, hc], by simp [Run.extend], ?_, ?_⟩
  · exact hasFlag_or_of_left _ _ hsum
  · intro m hm
    simp only [Run.extend, List.mem_cons] at hm
    rcases hm with hm | hm
    · subst hm; exact subset_or_right _ _
    · exact subset_or_of_subset _ (hsub m hm)

theorem Summary.add_ok {k : UInt64} (x : Summary V) (smp : Sample V) (arr : Int) (flags : Flags)
    (lag : Nat) (hs : x.series = k) (hc : x.count = x.members.length)
    (hsum : hasFlag x.flags Flag.SUMMARISED)
    (hsub : ∀ m ∈ x.members, Flags.subset m.flags x.flags)
    (hfold : x.sum = foldSum (memberValues x.members)) :
    SumOK k (x.add smp arr flags lag) := by
  refine ⟨hs, by simp [Summary.add, hc], by simp [Summary.add], ?_, ?_, ?_⟩
  · exact hasFlag_or_of_left _ _ hsum
  · intro m hm
    simp only [Summary.add, List.mem_cons] at hm
    rcases hm with hm | hm
    · subst hm; exact subset_or_right _ _
    · exact subset_or_of_subset _ (hsub m hm)
  · simp only [Summary.add, memberValues_cons, foldSum_snoc, hfold]

theorem Summary.empty_add_ok (smp : Sample V) (arr : Int) (flags : Flags) (lag : Nat) :
    SumOK smp.series ((Summary.empty smp.series arr).add smp arr flags lag) :=
  Summary.add_ok _ _ _ _ _ rfl rfl (by simp only [Summary.empty]; decide)
    (by simp [Summary.empty]) (by simp [Summary.empty, memberValues, foldSum])

theorem sampleRecord_ok (cfg : Config V) (sc : SeriesConfig V) (now : Int) (smp : Sample V)
    (flags : Flags) (kept : Bool) (sup lag : Nat) (rung : Rung) :
    OutOK smp.series [sampleRecord cfg sc now smp flags kept sup lag rung] ∧
      acct smp.series [sampleRecord cfg sc now smp flags kept sup lag rung] = 1 + sup := by
  refine ⟨?_, ?_⟩
  · intro r hr; simp only [List.mem_singleton] at hr; subst hr
    exact ⟨rfl, by simp [RecOK, sampleRecord]⟩
  · simp [acct, sampleRecord, Record.series, Record.weight, mkVerdict]

theorem startRun_stage (cfg : Config V) (now arr : Int) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) (h : PendOK smp.series ss.pending) :
    StageOK smp.series ss (startRun cfg now arr smp flags lag ss) 1 := by
  obtain ⟨h1, h2⟩ := flushPending_spec cfg now ss h
  refine ⟨h1, ?_, Run.start_ok smp arr flags lag⟩
  simp only [startRun, h2, flushPending_fst, SeriesState.pend, Pending.count, Run.start]
  omega

theorem startSummary_stage (cfg : Config V) (now arr : Int) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) (h : PendOK smp.series ss.pending) :
    StageOK smp.series ss (startSummary cfg now arr smp flags lag ss) 1 := by
  obtain ⟨h1, h2⟩ := flushPending_spec cfg now ss h
  refine ⟨h1, ?_, Summary.empty_add_ok smp arr flags lag⟩
  simp only [startSummary, h2, flushPending_fst, SeriesState.pend, Pending.count, Summary.add,
    Summary.empty]
  omega

/-- Section 10 (2), per series: the ladder accounts for the sample exactly once. -/
theorem ladder_stage (cfg : Config V) (sc : SeriesConfig V) (now arr : Int) (smp : Sample V)
    (flags : Flags) (lag : Nat) (ss : SeriesState V) (h : PendOK smp.series ss.pending) :
    StageOK smp.series ss (ladder cfg sc now arr smp flags lag ss) 1 := by
  unfold ladder
  split
  · -- pass
    obtain ⟨h1, h2⟩ := sampleRecord_ok cfg sc now smp flags false ss.heldSuppressed lag ss.rung
    refine ⟨h1, ?_, h⟩
    simp only [h2, SeriesState.pend]; omega
  · -- dedup
    split
    · rename_i r hp
      split
      · refine ⟨OutOK.nil _, ?_, ?_⟩
        · simp [SeriesState.pend, Pending.count, hp, Run.extend]; omega
        · rw [hp] at h; exact Run.extend_ok r smp arr flags lag h
      · exact startRun_stage cfg now arr smp flags lag ss h
    · exact startRun_stage cfg now arr smp flags lag ss h
  · -- summarise
    split
    · rename_i x hp
      rw [hp] at h
      obtain ⟨hs, hc, _, hsum, hsub, hfold⟩ := h
      refine ⟨OutOK.nil _, ?_, Summary.add_ok x smp arr flags lag hs hc hsum hsub hfold⟩
      simp [SeriesState.pend, Pending.count, hp, Summary.add]; omega
    · exact startSummary_stage cfg now arr smp flags lag ss h
  · -- sample
    dsimp only
    split
    · obtain ⟨h1, h2⟩ := sampleRecord_ok cfg sc now smp flags true ss.heldSuppressed lag ss.rung
      refine ⟨h1, ?_, h⟩
      simp only [h2, SeriesState.pend]; omega
    · refine ⟨OutOK.nil _, ?_, h⟩
      simp [SeriesState.pend]; omega

/-- The whole per-series step: conservation with increment one (fail-open, per series). -/
theorem processSeries_stage (cfg : Config V) (sc : SeriesConfig V) (now : Int) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) (h : PendOK smp.series ss0.pending) :
    let r := processSeries cfg sc now gc smp ss0
    OutOK smp.series r.out ∧ acct smp.series r.out + r.ss.pend = ss0.pend + 1 ∧
      PendOK smp.series r.ss.pending := by
  simp only [processSeries]
  obtain ⟨a1, a2, a3⟩ := rollWindow_stage cfg sc now now ss0 h
  generalize rollWindow cfg sc now now ss0 = r1 at a1 a2 a3
  obtain ⟨b1, b2, b3⟩ := escalate_stage cfg sc now
    { r1.1 with windowCount := satU32 (r1.1.windowCount + 1) } a3
  generalize escalate cfg sc now { r1.1 with windowCount := satU32 (r1.1.windowCount + 1) } = r3
    at b1 b2 b3
  generalize hf : hotFlags cfg sc r3.1 smp now r3.1.windowCount gc = flags
  generalize hu : updateState sc r3.1 smp now (hasFlag flags Flag.DELAYED)
    (hasFlag flags Flag.OUT_OF_ORDER) = ss4
  have hp4 : ss4.pending = r3.1.pending := by rw [← hu]; rfl
  have hh4 : ss4.heldSuppressed = r3.1.heldSuppressed := by rw [← hu]; rfl
  obtain ⟨c1, c2, c3⟩ := ladder_stage cfg sc now now smp flags (lagMs (satSub now smp.eventNs))
    ss4 (hp4 ▸ b3)
  refine ⟨OutOK.append (OutOK.append a1 b1) c1, ?_, c3⟩
  simp only [acct_append]
  simp only [SeriesState.pend, hp4, hh4] at c2 b2 a2 ⊢
  omega

end Plausibility
