import PlausibilitySpec.Proofs.Staleness
/-!
# Open properties 7, 8 and 6

* 7, bounded state: a sample creates a series only while `series_count < max_series` of the table
  in force, so the series count never exceeds the largest `max_series` of any table seen
  (`series_bounded`), and with a single table never exceeds its `max_series`
  (`series_bounded_fixed`). Staleness, `tick` and `flush` never change the count; `retire` of a
  live series decreases it by exactly one (`retire_size_live`).
* 8, table validity: `step` installs a table only if it is valid and newer (`step_config`), so
  from a valid initial table every table in force is valid (`config_valid_reachable`).
* 6, held state: in every reachable state, a series not at the sample rung has
  `held_suppressed = 0` (`held_zero_reachable`).
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]

/-! ## 7. Bounded state -/

theorem mem_of_getElem? {t : Std.HashMap UInt64 (SeriesState V)} {k : UInt64}
    {ss : SeriesState V} (h : t[k]? = some ss) : k ∈ t := by
  rw [Std.HashMap.mem_iff_isSome_getElem?, h]; rfl

theorem size_insert_of_getElem? {t : Std.HashMap UInt64 (SeriesState V)} {k : UInt64}
    {ss v : SeriesState V} (h : t[k]? = some ss) : (t.insert k v).size = t.size := by
  rw [Std.HashMap.size_insert, ite_eq_left (mem_of_getElem? h)]

theorem size_insert_le (t : Std.HashMap UInt64 (SeriesState V)) (k : UInt64)
    (v : SeriesState V) : (t.insert k v).size ≤ t.size + 1 := by
  rw [Std.HashMap.size_insert]; split <;> omega

theorem forEachSeries_size (f : State V → UInt64 → State V × List (Record V))
    (hf : ∀ st s, (f st s).1.table.size = st.table.size) :
    ∀ l st, (forEachSeries f st l).1.table.size = st.table.size
  | [], _ => rfl
  | s :: rest, st => (forEachSeries_size f hf rest _).trans (hf st s)

theorem fireOne_size (cfg : Config V) (st : State V) (s : UInt64) :
    (fireOne cfg st s).1.table.size = st.table.size := by
  unfold fireOne
  split
  · rfl
  · rename_i ss hss
    split
    · exact size_insert_of_getElem? hss
    · rfl

theorem fireStaleness_size (cfg : Config V) (st : State V) :
    (fireStaleness cfg st).1.table.size = st.table.size := by
  have h := forEachSeries_size _ (fireOne_size cfg)
  unfold fireStaleness
  split
  · exact h _ _
  · split
    · split
      · exact h _ _
      · rfl
    · rfl

theorem flushSeries_size (cfg : Config V) (st : State V) (s : UInt64) :
    (flushSeries cfg st s).1.table.size = st.table.size := by
  unfold flushSeries
  split
  · rfl
  · rename_i ss hss
    exact size_insert_of_getElem? hss

/-- `flush` never changes the series count. -/
theorem flush_size (cfg : Config V) (st : State V) :
    (flush cfg st).1.table.size = st.table.size :=
  forEachSeries_size _ (flushSeries_size cfg) _ _

/-- `tick` never changes the series count. -/
theorem tick_size (cfg : Config V) (st : State V) (t : Int64) :
    (tick cfg st t).1.table.size = st.table.size :=
  fireStaleness_size cfg _

theorem observeSeries_table (cfg : Config V) (st : State V) (smp : Sample V)
    (ss : SeriesState V) :
    ∃ v, (observeSeries cfg st smp ss).1.table = st.table.insert smp.series v := by
  refine ⟨(processSeries cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
    (rollGlobal cfg st).globalWindowCount smp ss).ss, ?_⟩
  unfold observeSeries
  dsimp only
  rw [rollGlobal_table]

/-- `retire` removes exactly the retired series from the count. -/
theorem retire_size (cfg : Config V) (st : State V) (k : UInt64) :
    (retire cfg st k).1.table.size = if k ∈ st.table then st.table.size - 1 else st.table.size := by
  unfold retire
  split
  · rename_i hnone
    have : k ∉ st.table := by
      rw [Std.HashMap.mem_iff_isSome_getElem?, hnone]; simp
    rw [ite_eq_right this]
  · exact Std.HashMap.size_erase

/-- **Open property 7 (second part).** Retiring a live series decreases the series count by
exactly one. -/
theorem retire_size_live (cfg : Config V) (st : State V) (k : UInt64) (ss : SeriesState V)
    (h : st.table[k]? = some ss) : (retire cfg st k).1.table.size + 1 = st.table.size := by
  have hm := mem_of_getElem? h
  rw [retire_size, ite_eq_left hm]
  have : st.table.size ≠ 0 := by
    intro hz
    have he : st.table.isEmpty = true := by
      rw [Std.HashMap.isEmpty_eq_size_eq_zero, hz]; rfl
    exact Std.HashMap.isEmpty_iff_forall_not_mem.mp he k hm
  omega

/-- Revision 7: the lazy retire of a cluster member never adds a series. -/
theorem clusterRetire_size (cfg : Config V) (st : State V) (smp : Sample V) :
    (clusterRetire cfg st smp).1.table.size ≤ st.table.size := by
  unfold clusterRetire
  split
  · exact Nat.le_refl _
  · rw [retire_size]; split <;> omega

/-- A sample creates at most one series, and only while the count is below the `max_series` of
the table in force (section 5 step 2): afterwards the count is at most the larger of the count
before and `max_series`. (Revision 7: the series created is the sample's effective series, and
the lazy retire of the sample's own id may first remove one.) -/
theorem observe_size (cfg : Config V) (st : State V) (smp : Sample V) :
    (observe cfg st smp).1.table.size ≤ max st.table.size cfg.maxSeries ∧
    (observe cfg st smp).1.table.size ≤ st.table.size + 1 := by
  rw [observe_eq]
  dsimp only
  have h1 := fireStaleness_size cfg { st with now := max st.now smp.arrivalNs }
  generalize fireStaleness cfg _ = r at h1 ⊢
  change r.1.table.size = st.table.size at h1
  have h2 := clusterRetire_size cfg r.1 smp
  generalize clusterRetire cfg r.1 smp = r1 at h2 ⊢
  unfold observeRest
  split
  · split
    · show r1.1.table.size ≤ _ ∧ r1.1.table.size ≤ _
      omega
    · rename_i hcap
      obtain ⟨v, hv⟩ := observeSeries_table cfg r1.1 (smp.keyed cfg)
        (initSeries (cfg.resolve (smp.keyed cfg).series (smp.keyed cfg).cls) r1.1.now)
      rw [hv]
      have := size_insert_le r1.1.table (smp.keyed cfg).series v
      omega
  · rename_i ss hss
    obtain ⟨v, hv⟩ := observeSeries_table cfg r1.1 (smp.keyed cfg) ss
    rw [hv, size_insert_of_getElem? hss]
    omega

/-- The largest `max_series` among the table events of a stream. -/
def cfgCap : List (Event V) → Nat
  | [] => 0
  | .config c :: rest => max c.maxSeries (cfgCap rest)
  | _ :: rest => cfgCap rest

theorem step_size (cs : Config V × State V) (e : Event V) (B : Nat)
    (h1 : cs.2.table.size ≤ B) (h2 : cs.1.maxSeries ≤ B)
    (h3 : ∀ c, e = .config c → c.maxSeries ≤ B) :
    (step cs e).1.2.table.size ≤ B ∧ (step cs e).1.1.maxSeries ≤ B := by
  cases e with
  | config c =>
    simp only [step]
    split
    · exact ⟨h1, h3 c rfl⟩
    · exact ⟨h1, h2⟩
  | sample smp =>
    simp only [step]
    have := (observe_size cs.1 cs.2 smp).1
    exact ⟨by omega, h2⟩
  | tick t => simp only [step]; rw [tick_size]; exact ⟨h1, h2⟩
  | flush => simp only [step]; rw [flush_size]; exact ⟨h1, h2⟩
  | retire k =>
    simp only [step]; rw [retire_size]
    refine ⟨?_, h2⟩
    split <;> omega

theorem runEvents_size : ∀ (evs : List (Event V)) (cs : Config V × State V) (B : Nat),
    cs.2.table.size ≤ B → cs.1.maxSeries ≤ B → cfgCap evs ≤ B →
    (runEvents cs evs).1.2.table.size ≤ B
  | [], _, _, h1, _, _ => h1
  | e :: rest, cs, B, h1, h2, h3 => by
    have hc : ∀ c, e = .config c → c.maxSeries ≤ B := by
      rintro c rfl; simp only [cfgCap] at h3; omega
    have hr : cfgCap rest ≤ B := by
      cases e <;> simp only [cfgCap] at h3 <;> omega
    obtain ⟨g1, g2⟩ := step_size cs e B h1 h2 hc
    exact runEvents_size rest (step cs e).1 B g1 g2 hr

/-- **Open property 7.** The series count never exceeds the largest `max_series` of the initial
table and of any table event in the stream (accepted or not). A table that lowers `max_series`
does not evict series, so the bound is the maximum, not the current value. -/
theorem series_bounded (b : Bool) (cfg : Config V) (evs : List (Event V)) :
    (runEvents (cfg, State.init b) evs).1.2.table.size ≤ max cfg.maxSeries (cfgCap evs) :=
  runEvents_size evs _ _ (by simp [State.init]) (Nat.le_max_left _ _) (Nat.le_max_right _ _)

/-- With no table event that raises `max_series`, `series_count <= max_series`. -/
theorem series_bounded_fixed (b : Bool) (cfg : Config V) (evs : List (Event V))
    (h : ∀ c, Event.config c ∈ evs → c.maxSeries ≤ cfg.maxSeries) :
    (runEvents (cfg, State.init b) evs).1.2.table.size ≤ cfg.maxSeries := by
  have hc : cfgCap evs ≤ cfg.maxSeries := by
    clear b
    induction evs with
    | nil => simp [cfgCap]
    | cons e rest ih =>
      have ih' := ih (fun c hc => h c (List.mem_cons_of_mem _ hc))
      cases e with
      | config c =>
        have := h c List.mem_cons_self
        simp only [cfgCap]; omega
      | _ => simpa [cfgCap] using ih'
  have := series_bounded b cfg evs
  omega

/-! ## 8. Only valid tables are installed -/

/-- **Open property 8.** After any event, the table in force is the previous one, or a valid
table with a greater version. -/
theorem step_config (cs : Config V × State V) (e : Event V) :
    (step cs e).1.1 = cs.1 ∨
      ((step cs e).1.1.valid = true ∧ (step cs e).1.1.version > cs.1.version) := by
  cases e with
  | config c =>
    simp only [step]
    split
    · rename_i h
      simp only [Bool.and_eq_true, decide_eq_true_eq] at h
      exact Or.inr h
    · exact Or.inl rfl
  | _ => exact Or.inl rfl

/-- From a valid initial table, the table in force is valid in every reachable state, and its
version never decreases. -/
theorem config_valid_reachable : ∀ (evs : List (Event V)) (cs : Config V × State V),
    cs.1.valid = true →
    (runEvents cs evs).1.1.valid = true ∧ (runEvents cs evs).1.1.version ≥ cs.1.version
  | [], _, h => ⟨h, Nat.le_refl _⟩
  | e :: rest, cs, h => by
    have hs : (step cs e).1.1.valid = true ∧ (step cs e).1.1.version ≥ cs.1.version := by
      rcases step_config cs e with h' | h'
      · rw [h']; exact ⟨h, Nat.le_refl _⟩
      · exact ⟨h'.1, Nat.le_of_lt h'.2⟩
    have := config_valid_reachable rest (step cs e).1 hs.1
    simp only [runEvents]
    exact ⟨this.1, Nat.le_trans hs.2 this.2⟩

/-! ## 6. Held state is zero outside the sample rung -/

/-- Per series: not at the sample rung implies nothing held. -/
def HeldZero (ss : SeriesState V) : Prop := ss.rung ≠ .sample → ss.heldSuppressed = 0

/-- Every live series satisfies `HeldZero`. -/
def HZInv (st : State V) : Prop :=
  ∀ (s : UInt64) (ss : SeriesState V), st.table[s]? = some ss → HeldZero ss

theorem emitHeld_held (cfg : Config V) (now : Int64) (k : UInt64) (ss : SeriesState V) :
    (emitHeld cfg now k ss).1.heldSuppressed = 0 ∧ (emitHeld cfg now k ss).1.rung = ss.rung := by
  unfold emitHeld; split
  · simp
  · rename_i h; simp; omega

theorem flushPending_hz (cfg : Config V) (now : Int64) (ss : SeriesState V) (h : HeldZero ss) :
    HeldZero (flushPending cfg now ss).1 := by
  rw [flushPending_fst]; exact h

theorem emitHeld_hz (cfg : Config V) (now : Int64) (k : UInt64) (ss : SeriesState V) :
    HeldZero (emitHeld cfg now k ss).1 := fun _ => (emitHeld_held cfg now k ss).1

theorem leaveSample_hz (cfg : Config V) (now : Int64) (s : UInt64) (r1 : SeriesState V)
    (newR : Rung) (hz : HeldZero r1) :
    HeldZero (leaveSample cfg now s (r1.rung = .sample) (setRung r1 newR)).1 := by
  unfold leaveSample
  split
  · exact emitHeld_hz cfg now s _
  · rename_i hn
    intro hrung
    rw [(setRung_core r1 newR).2.1]
    by_cases hs : r1.rung = .sample
    · exfalso; apply hn
      simp only [hs, decide_true, Bool.true_and, decide_eq_true_eq]
      exact hrung
    · exact hz hs

theorem rollWindow_hz (cfg : Config V) (sc : SeriesConfig V) (s : UInt64) (now arr : Int64)
    (ss : SeriesState V) (h : HeldZero ss) : HeldZero (rollWindow cfg sc s now arr ss).1 := by
  unfold rollWindow
  split
  · dsimp only
    apply leaveSample_hz
    apply flushPending_hz
    exact h
  · exact h

theorem escalate_hz (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (ss : SeriesState V)
    (h : HeldZero ss) : HeldZero (escalate cfg sc now ss).1 := by
  unfold escalate
  dsimp only
  split
  · rename_i hgt
    intro hrung
    rw [(setRung_core _ _).2.1, flushPending_fst]
    apply h
    intro hs
    rw [hs] at hgt
    revert hgt
    cases target sc.budget ss.windowCount <;> simp [Rung.toNat]
  · exact h

theorem ladder_hz (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64) (smp : Sample V)
    (flags : Flags) (lag : Nat) (ss : SeriesState V) (h : HeldZero ss) :
    HeldZero (ladder cfg sc now arr smp flags lag ss).1 := by
  unfold ladder
  split
  · intro _; simp [emitSample]
  · rename_i hr
    have hz : ss.heldSuppressed = 0 := h (by rw [hr]; simp)
    split
    · split
      · intro _; exact hz
      · intro _; simp [startRun, flushPending_fst, hz]
    · intro _; simp [startRun, flushPending_fst, hz]
  · rename_i hr
    have hz : ss.heldSuppressed = 0 := h (by rw [hr]; simp)
    split
    · split
      · intro _; exact hz
      · intro _; simp [startSummary, flushPending_fst, hz]
    · intro _; simp [startSummary, flushPending_fst, hz]
  · rename_i hr
    dsimp only
    split
    · intro _; simp [emitSample]
    · intro hn
      exfalso; apply hn
      split
      · simp only [holdSample]; rw [(emitHeld_held ..).2]; exact hr
      · simp only [holdSample]; exact hr

theorem processSeries_hz (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) (h : HeldZero ss0) :
    HeldZero (processSeries cfg sc now gc smp ss0).ss := by
  simp only [processSeries]
  apply ladder_hz
  have h1 := rollWindow_hz cfg sc smp.series now now ss0 h
  have h2 := escalate_hz cfg sc now
    { (rollWindow cfg sc smp.series now now ss0).1 with
      windowCount := satU32 ((rollWindow cfg sc smp.series now now ss0).1.windowCount + 1) }
    h1
  exact h2

theorem initSeries_hz (sc : SeriesConfig V) (arr : Int64) : HeldZero (initSeries sc arr) :=
  fun _ => rfl

theorem hz_insert (st : State V) (hi : HZInv st) (k : UInt64) (v : SeriesState V)
    (hv : HeldZero v) :
    ∀ (s : UInt64) (ss : SeriesState V), (st.table.insert k v)[s]? = some ss → HeldZero ss := by
  intro s ss h
  rw [getElem?_insert_eq] at h
  split at h
  · cases h; exact hv
  · exact hi s ss h

theorem fireOne_hz (cfg : Config V) (st : State V) (s : UInt64) (hi : HZInv st) :
    HZInv (fireOne cfg st s).1 := by
  unfold fireOne
  split
  · exact hi
  · split
    · exact hz_insert st hi s _ (fun _ => (emitHeld_held ..).1)
    · exact hi

theorem forEachSeries_hz (f : State V → UInt64 → State V × List (Record V))
    (hf : ∀ st s, HZInv st → HZInv (f st s).1) :
    ∀ l st, HZInv st → HZInv (forEachSeries f st l).1
  | [], _, h => h
  | s :: rest, st, h => forEachSeries_hz f hf rest _ (hf st s h)

theorem fireStaleness_hz (cfg : Config V) (st : State V) (hi : HZInv st) :
    HZInv (fireStaleness cfg st).1 := by
  have h := forEachSeries_hz _ (fun st s => fireOne_hz cfg st s)
  unfold fireStaleness
  split
  · exact h _ _ hi
  · split
    · split
      · exact h _ _ hi
      · exact hi
    · exact hi

theorem observeSeries_hz (cfg : Config V) (st : State V) (smp : Sample V) (ss : SeriesState V)
    (hi : HZInv st) (hss : HeldZero ss) : HZInv (observeSeries cfg st smp ss).1 := by
  unfold observeSeries
  dsimp only
  have := hz_insert st hi smp.series _ (processSeries_hz cfg (cfg.resolve smp.series smp.cls)
    (rollGlobal cfg st).now (rollGlobal cfg st).globalWindowCount smp ss hss)
  intro s ss' h
  rw [rollGlobal_table] at h
  exact this s ss' h

theorem flushSeries_hz (cfg : Config V) (st : State V) (s : UInt64) (hi : HZInv st) :
    HZInv (flushSeries cfg st s).1 := by
  unfold flushSeries
  split
  · exact hi
  · exact hz_insert st hi s _ (fun _ => (emitHeld_held ..).1)

theorem retire_hz (cfg : Config V) (st : State V) (k : UInt64) (hi : HZInv st) :
    HZInv (retire cfg st k).1 := by
  intro s ss h
  rw [retire_table] at h
  split at h
  · cases h
  · exact hi s ss h

theorem observe_hz (cfg : Config V) (st : State V) (smp : Sample V) (hi : HZInv st) :
    HZInv (observe cfg st smp).1 := by
  rw [observe_eq]
  dsimp only
  have h1 := fireStaleness_hz cfg { st with now := max st.now smp.arrivalNs } hi
  generalize fireStaleness cfg _ = r at h1 ⊢
  have h2 : HZInv (clusterRetire cfg r.1 smp).1 := by
    unfold clusterRetire
    split
    · exact h1
    · exact retire_hz cfg r.1 smp.series h1
  generalize clusterRetire cfg r.1 smp = r1 at h2 ⊢
  unfold observeRest
  split
  · split
    · exact h2
    · exact observeSeries_hz cfg _ _ _ h2 (fun _ => rfl)
  · rename_i ss hss
    exact observeSeries_hz cfg _ _ _ h2 (h2 _ _ hss)

theorem step_hz (cs : Config V × State V) (e : Event V) (hi : HZInv cs.2) :
    HZInv (step cs e).1.2 := by
  cases e with
  | config c => simp only [step]; split <;> exact hi
  | sample smp => exact observe_hz _ _ smp hi
  | tick t => exact fireStaleness_hz _ _ hi
  | flush => exact forEachSeries_hz _ (fun st s => flushSeries_hz _ st s) _ _ hi
  | retire k => exact retire_hz _ _ k hi

theorem runEvents_hz : ∀ (evs : List (Event V)) (cs : Config V × State V), HZInv cs.2 →
    HZInv (runEvents cs evs).1.2
  | [], _, h => h
  | e :: rest, cs, h => runEvents_hz rest (step cs e).1 (step_hz cs e h)

/-- **Open property 6.** In every reachable state, a series that is not at the sample rung holds
nothing: `held_suppressed = 0`. -/
theorem held_zero_reachable (b : Bool) (cfg : Config V) (evs : List (Event V)) (s : UInt64)
    (ss : SeriesState V) (h : (runEvents (cfg, State.init b) evs).1.2.table[s]? = some ss)
    (hr : ss.rung ≠ .sample) : ss.heldSuppressed = 0 :=
  runEvents_hz evs (cfg, State.init b) (fun s ss h => by simp [State.init] at h) s ss h hr

end Plausibility
