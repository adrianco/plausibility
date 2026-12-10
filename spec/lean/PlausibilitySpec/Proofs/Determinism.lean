import PlausibilitySpec.Proofs.Basic
/-!
# Section 10 (3): determinism

`observe`, `tick`, `flush` and `runEvents` are total pure functions of the threshold table,
the state and the input: they read no clock, perform no I/O and use no randomness, so equal
inputs give equal outputs. Stated explicitly for event streams from the initial state.
-/
namespace Plausibility

variable {V : Type} [ValueOps V]

theorem determinism (b : Bool) (cfg : Config V) (evs₁ evs₂ : List (Event V)) (h : evs₁ = evs₂) :
    runEvents (cfg, State.init b) evs₁ = runEvents (cfg, State.init b) evs₂ := by
  rw [h]

/-- The output of a stream is the concatenation of the outputs of its events, each a function
of the configuration and state reached so far (no hidden inputs). -/
theorem runEvents_cons (cs : Config V × State V) (e : Event V) (rest : List (Event V)) :
    (runEvents cs (e :: rest)).2 = (step cs e).2 ++ (runEvents (step cs e).1 rest).2 := rfl

end Plausibility
