import PlausibilitySpec.Proofs.Accounting
/-!
# Section 10 (5) no hidden hazards and (6) summary exactness
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

/-- **Section 10 (5), no hidden hazards.** In the output of any event stream, every record
accounts for exactly its members (`1 + suppressed` is their number): for a `Sample`, the sample
and the samples dropped at the sample rung since the last kept one; for a `Run` or `Summary`,
the samples folded into it; for a held run, the dropped samples. Every flag set on any of
those samples is set in the record's verdict, and every `Run` and `Summary` is `SUMMARISED`
with a `count` of at most `u32::MAX` (revision 5 size limit), so `suppressed` is exact. -/
theorem no_hidden_hazards (b : Bool) (cfg : Config V) (evs : List (Event V))
    (r : Record V) (hr : r ∈ (runEvents (cfg, State.init b) evs).2) :
    r.weight = r.members.length ∧
    (∀ m ∈ r.members, ∀ f, hasFlag m.flags f = true → hasFlag r.verdict.flags f = true) ∧
    match r.body with
    | .run x => hasFlag r.verdict.flags Flag.SUMMARISED = true ∧ x.count ≤ U32_MAX
    | .summary x => hasFlag r.verdict.flags Flag.SUMMARISED = true ∧ x.count ≤ U32_MAX
    | _ => True := by
  have h := (runEvents_ok evs (cfg, State.init b) (init_inv b)).2.1 r hr
  obtain ⟨h1, h2, h3⟩ := h
  refine ⟨h1, fun m hm f hf => subset_hasFlag f (h2 m hm) hf, ?_⟩
  split
  · rename_i x hx; rw [hx] at h3; exact h3
  · rename_i x hx; rw [hx] at h3; exact ⟨h3.1, h3.2.2.2⟩
  · trivial

/-- **Section 10 (6), summary exactness.** Every emitted summary's `count` is the number of
samples added to it and its `sum` is the left fold of `+`, from `+0.0`, over their non-NaN
values in arrival order. -/
theorem summary_exact (b : Bool) (cfg : Config V) (evs : List (Event V))
    (r : Record V) (hr : r ∈ (runEvents (cfg, State.init b) evs).2) (x : Summary V)
    (hx : r.body = .summary x) :
    x.count = x.members.length ∧
      x.sum = ((x.members.reverse.map (·.sample.value)).filter (fun v => !isNaN v)).foldl
        (fun acc v => add acc v) zero := by
  have h := (runEvents_ok evs (cfg, State.init b) (init_inv b)).2.1 r hr
  obtain ⟨_, _, h3⟩ := h
  rw [hx] at h3
  exact ⟨h3.2.1, h3.2.2.1⟩

/-- Where each sample goes: the ladder puts the observed sample, with the flags computed for
it, among the members of a record it emits (pass rung, or kept at the sample rung), of the
pending run or summary (dedup, summarise), or of the held samples (dropped at the sample
rung, accounted for later by the next kept `Sample` or the held run). -/
theorem ladder_accounts (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64)
    (smp : Sample V) (flags : Flags) (lag : Nat) (ss : SeriesState V) :
    let r := ladder cfg sc now arr smp flags lag ss
    let m : Member V := ⟨smp, flags⟩
    (∃ rec ∈ r.2, m ∈ rec.members) ∨
    (match r.1.pending with
     | .run x => m ∈ x.members
     | .summary x => m ∈ x.members
     | .none => False) ∨
    m ∈ r.1.heldMembers := by
  unfold ladder
  split
  · left; exact ⟨_, List.mem_singleton_self _, by simp [Record.members, sampleRecord]⟩
  · right; left
    cases hp : ss.pending with
    | run r =>
      by_cases hb : bitsEq r.value smp.value = true ∧ r.count < U32_MAX
      · simp [hb.1, hb.2, Run.extend]
      · have : (bitsEq r.value smp.value && decide (r.count < U32_MAX)) = false := by
          simpa using hb
        simp [this, startRun, flushPending_fst, Run.start]
    | none => simp [startRun, flushPending_fst, Run.start]
    | summary _ => simp [startRun, flushPending_fst, Run.start]
  · right; left
    cases hp : ss.pending with
    | summary x =>
      by_cases hc : x.count < U32_MAX
      · simp [hc, Summary.add]
      · simp [hc, startSummary, flushPending_fst, Summary.add]
    | none => simp [startSummary, flushPending_fst, Summary.add]
    | run _ => simp [startSummary, flushPending_fst, Summary.add]
  · dsimp only
    split
    · left; exact ⟨_, List.mem_singleton_self _, by simp [Record.members, sampleRecord]⟩
    · right; right; simp [holdSample]

end Plausibility
