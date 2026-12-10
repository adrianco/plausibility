import PlausibilitySpec.Proofs.Accounting
/-!
# Section 10 (5) no hidden hazards and (6) summary exactness
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

/-- **Section 10 (5), no hidden hazards.** In the output of any event stream, every `Run` and
`Summary` has `SUMMARISED`, and every flag set on any sample folded into it is set in its
verdict. -/
theorem no_hidden_hazards (b : Bool) (cfg : Config V) (evs : List (Event V))
    (r : Record V) (hr : r ∈ (runEvents (cfg, State.init b) evs).2) :
    match r.body with
    | .run x => hasFlag r.verdict.flags Flag.SUMMARISED = true ∧
        ∀ m ∈ x.members, ∀ f, hasFlag m.flags f = true → hasFlag r.verdict.flags f = true
    | .summary x => hasFlag r.verdict.flags Flag.SUMMARISED = true ∧
        ∀ m ∈ x.members, ∀ f, hasFlag m.flags f = true → hasFlag r.verdict.flags f = true
    | _ => True := by
  have h := (runEvents_ok evs (cfg, State.init b) (init_inv b)).2.1 r hr
  unfold RecOK at h
  split
  · rename_i x hx; rw [hx] at h
    exact ⟨h.1, fun m hm f hf => subset_hasFlag f (h.2 m hm) hf⟩
  · rename_i x hx; rw [hx] at h
    exact ⟨h.1, fun m hm f hf => subset_hasFlag f (h.2.1 m hm) hf⟩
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
  unfold RecOK at h
  rw [hx] at h
  exact ⟨h.2.2.1, h.2.2.2⟩

/-- What is folded: at the dedup and summarise rungs, the ladder puts the observed sample,
with the flags computed for it, at the head of the pending record's members (the members of
a record are exactly the samples folded into it, newest first). -/
theorem ladder_folds (cfg : Config V) (sc : SeriesConfig V) (now arr : Int) (smp : Sample V)
    (flags : Flags) (lag : Nat) (ss : SeriesState V)
    (h : ss.rung = .dedup ∨ ss.rung = .summarise) :
    match (ladder cfg sc now arr smp flags lag ss).1.pending with
    | .run x => x.members.head? = some ⟨smp, flags⟩
    | .summary x => x.members.head? = some ⟨smp, flags⟩
    | .none => False := by
  unfold ladder
  rcases h with h | h <;> simp only [h]
  · cases hp : ss.pending with
    | run r =>
      by_cases hb : bitsEq r.value smp.value = true
      · simp [hb, Run.extend]
      · simp [hb, startRun, flushPending_fst, Run.start]
    | none => simp [startRun, flushPending_fst, Run.start]
    | summary _ => simp [startRun, flushPending_fst, Run.start]
  · cases hp : ss.pending with
    | summary x => simp [Summary.add]
    | none => simp [startSummary, flushPending_fst, Summary.add]
    | run _ => simp [startSummary, flushPending_fst, Summary.add]

end Plausibility
