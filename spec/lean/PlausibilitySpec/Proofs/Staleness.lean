import PlausibilitySpec.Proofs.Revision6
/-!
# Open property 1: the staleness index fires in exactly the reference order (6.1)

* `cmpDeadline` is a lawful, transitive comparison (`TransCmp`, `LawfulEqCmp`).
* `collectDue_spec`: popping the index returns exactly its entries `<= now`, strictly ascending.
* `refDue_spec`: the reference due list is the strictly ascending list of due `(deadline, series)`.
* `IndexInv`: the index holds exactly `(deadline_ns, s)` for every live series not yet reported
  missing. It holds initially and is preserved by every event in index mode.
* `fireStaleness_index`: in index mode, under `IndexInv`, `fireStaleness` fires `refDue` in order.
* `staleness_index_eq_ref`: runs with `referenceStaleness` true and false emit identical records.
-/
set_option linter.unusedSectionVars false

namespace Plausibility

open Std

variable {V : Type} [ValueOps V]

/-! ## The order on index entries -/

theorem cmpDeadline_eq_lex :
    cmpDeadline = compareLex (compareOn (·.1 : Int64 × UInt64 → Int64)) (compareOn (·.2)) := by
  funext a b
  simp only [cmpDeadline, compareLex, compareOn]
  cases compare a.1 b.1 <;> rfl

instance : TransCmp cmpDeadline := by rw [cmpDeadline_eq_lex]; infer_instance

instance : LawfulEqCmp cmpDeadline where
  eq_of_compare {a b} h := by
    rw [cmpDeadline_eq_lex] at h
    simp only [compareLex_eq_eq, compareOn] at h
    exact Prod.ext (LawfulEqOrd.eq_of_compare h.1) (LawfulEqOrd.eq_of_compare h.2)

theorem int64_le_of_compare_isLE {a b : Int64} (h : (compare a b).isLE) : a ≤ b := by
  simp only [compare, compareOfLessAndEq] at h
  split at h
  · exact Int64.le_of_lt (by assumption)
  · split at h
    · subst_vars; exact Int64.le_refl _
    · simp at h

theorem fst_le_of_cmpDeadline {a b : Int64 × UInt64} (h : (cmpDeadline a b).isLE) :
    a.1 ≤ b.1 := by
  apply int64_le_of_compare_isLE
  simp only [cmpDeadline] at h
  revert h; cases compare a.1 b.1 <;> simp

/-- Two strictly ascending lists with the same elements are equal. -/
theorem eq_of_strict_of_mem_iff : ∀ {l₁ l₂ : List (Int64 × UInt64)},
    l₁.Pairwise (fun a b => cmpDeadline a b = .lt) →
    l₂.Pairwise (fun a b => cmpDeadline a b = .lt) →
    (∀ x, x ∈ l₁ ↔ x ∈ l₂) → l₁ = l₂
  | [], [], _, _, _ => rfl
  | [], b :: _, _, _, h => absurd ((h b).mpr List.mem_cons_self) (List.not_mem_nil)
  | a :: _, [], _, _, h => absurd ((h a).mp List.mem_cons_self) (List.not_mem_nil)
  | a :: t₁, b :: t₂, h₁, h₂, h => by
    rw [List.pairwise_cons] at h₁ h₂
    have hab : a = b := by
      rcases List.mem_cons.mp ((h a).mp List.mem_cons_self) with e | ha
      · exact e
      rcases List.mem_cons.mp ((h b).mpr List.mem_cons_self) with e | hb
      · exact e.symm
      have x := h₁.1 b hb
      have y := h₂.1 a ha
      rw [OrientedCmp.eq_swap (cmp := cmpDeadline), x] at y
      cases y
    subst hab
    congr 1
    apply eq_of_strict_of_mem_iff h₁.2 h₂.2
    intro x
    have ne : ∀ {t : List (Int64 × UInt64)}, (∀ y ∈ t, cmpDeadline a y = .lt) → x ∈ t → x ≠ a :=
      fun ht hx e => by subst e; have := ht x hx; rw [ReflCmp.compare_self (cmp := cmpDeadline)] at this; cases this
    constructor
    · intro hx
      rcases List.mem_cons.mp ((h x).mp (List.mem_cons_of_mem _ hx)) with e | e
      · exact absurd e (ne h₁.1 hx)
      · exact e
    · intro hx
      rcases List.mem_cons.mp ((h x).mpr (List.mem_cons_of_mem _ hx)) with e | e
      · exact absurd e (ne h₂.1 hx)
      · exact e

/-! ## `collectDue` pops exactly the entries `<= now`, in ascending order -/

theorem collectDue_spec (now : Int64) : ∀ (n : Nat) (idx : DeadlineIndex)
    (acc : List (Int64 × UInt64)), idx.size ≤ n →
    ∃ L, (collectDue now n idx acc).2 = acc.reverse ++ L ∧
      L.Pairwise (fun a b => cmpDeadline a b = .lt) ∧
      (∀ e, e ∈ L ↔ e ∈ idx ∧ e.1 ≤ now) ∧
      (∀ e, e ∈ (collectDue now n idx acc).1 ↔ e ∈ idx ∧ ¬ e.1 ≤ now)
  | 0, idx, acc, hn => by
    have he : idx.isEmpty := by
      rw [TreeSet.isEmpty_eq_size_eq_zero]; simp; omega
    have hm : ∀ e, e ∉ idx := TreeSet.isEmpty_iff_forall_not_mem.mp he
    refine ⟨[], by simp [collectDue], List.Pairwise.nil, ?_, ?_⟩
    · intro e; simp [hm e]
    · intro e; simp [collectDue, hm e]
  | n + 1, idx, acc, hn => by
    simp only [collectDue]
    split
    · rename_i m hmin
      have hmin' := (TreeSet.min?_eq_some_iff_mem_and_forall).mp hmin
      split
      · rename_i hle
        have hsz : (idx.erase m).size ≤ n := by
          rw [TreeSet.size_erase]
          have : idx.contains m := TreeSet.mem_iff_contains.mp hmin'.1
          simp [this]; omega
        obtain ⟨L, h1, h2, h3, h4⟩ := collectDue_spec now n (idx.erase m) (m :: acc) hsz
        refine ⟨m :: L, by rw [h1]; simp, ?_, ?_, ?_⟩
        · refine List.pairwise_cons.mpr ⟨fun y hy => ?_, h2⟩
          have hy' := ((h3 y).mp hy).1
          rw [TreeSet.mem_erase] at hy'
          have hle := hmin'.2 y hy'.2
          revert hle; cases hc : cmpDeadline m y <;> simp_all
        · intro e
          rw [List.mem_cons, h3, TreeSet.mem_erase]
          constructor
          · rintro (rfl | ⟨⟨_, h⟩, h'⟩)
            · exact ⟨hmin'.1, by simpa using hle⟩
            · exact ⟨h, h'⟩
          · rintro ⟨h, h'⟩
            by_cases e1 : e = m
            · exact Or.inl e1
            · right; refine ⟨⟨?_, h⟩, h'⟩
              rw [Ne, LawfulEqCmp.compare_eq_iff_eq (cmp := cmpDeadline)]
              exact fun x => e1 x.symm
        · intro e
          rw [h4, TreeSet.mem_erase]
          constructor
          · rintro ⟨⟨_, h⟩, h'⟩; exact ⟨h, h'⟩
          · rintro ⟨h, h'⟩
            refine ⟨⟨?_, h⟩, h'⟩
            rw [Ne, LawfulEqCmp.compare_eq_iff_eq (cmp := cmpDeadline)]
            rintro rfl; exact h' (by simpa using hle)
      · rename_i hgt
        refine ⟨[], by simp, List.Pairwise.nil, ?_, ?_⟩
        · intro e
          simp only [List.not_mem_nil, false_iff, not_and]
          intro he hle
          apply hgt; simp only [decide_eq_true_eq]
          exact Int64.le_trans (fst_le_of_cmpDeadline (hmin'.2 e he)) hle
        · intro e
          refine ⟨fun he => ⟨he, fun hle => hgt ?_⟩, fun h => h.1⟩
          simp only [decide_eq_true_eq]
          exact Int64.le_trans (fst_le_of_cmpDeadline (hmin'.2 e he)) hle
    · rename_i hnone
      have hm : ∀ e, e ∉ idx :=
        TreeSet.isEmpty_iff_forall_not_mem.mp (TreeSet.min?_eq_none_iff.mp hnone)
      refine ⟨[], by simp, List.Pairwise.nil, ?_, ?_⟩
      · intro e; simp [hm e]
      · intro e; simp [hm e]

/-! ## `refDue` is the strictly ascending list of due entries -/

/-- `(deadline, s)` is due: series `s` is live, not reported missing, with that deadline, and
the deadline has passed. -/
def DueP (st : State V) (e : Int64 × UInt64) : Prop :=
  ∃ ss, st.table[e.2]? = some ss ∧ ss.deadlineNs = e.1 ∧ ss.missingReported = false ∧
    e.1 ≤ st.now

theorem foldl_due_eq (now : Int64) : ∀ (l : List (UInt64 × SeriesState V))
    (acc : List (Int64 × UInt64)),
    l.foldl (fun acc b =>
      if decide (b.2.deadlineNs ≤ now) && !b.2.missingReported then (b.2.deadlineNs, b.1) :: acc
      else acc) acc =
    (l.filterMap fun b =>
      if decide (b.2.deadlineNs ≤ now) && !b.2.missingReported then some (b.2.deadlineNs, b.1)
      else none).reverse ++ acc
  | [], acc => by simp
  | b :: l, acc => by
    rw [List.foldl_cons, foldl_due_eq now l]
    by_cases h : (decide (b.2.deadlineNs ≤ now) && !b.2.missingReported) = true
    · have h' : b.2.deadlineNs ≤ now ∧ b.2.missingReported = false := by simpa using h
      simp [h']
    · have h' : ¬ (b.2.deadlineNs ≤ now ∧ b.2.missingReported = false) := by simpa using h
      simp [h']

theorem cmpDeadline_le_trans (a b c : Int64 × UInt64) :
    (cmpDeadline a b != .gt) = true → (cmpDeadline b c != .gt) = true →
    (cmpDeadline a c != .gt) = true := by
  intro h1 h2
  have h1' : (cmpDeadline a b).isLE := by revert h1; cases cmpDeadline a b <;> simp
  have h2' : (cmpDeadline b c).isLE := by revert h2; cases cmpDeadline b c <;> simp
  have := TransCmp.isLE_trans h1' h2'
  revert this; cases cmpDeadline a c <;> simp

theorem cmpDeadline_le_total (a b : Int64 × UInt64) :
    ((cmpDeadline a b != .gt) || (cmpDeadline b a != .gt)) = true := by
  have := OrientedCmp.eq_swap (cmp := cmpDeadline) (a := a) (b := b)
  revert this; cases cmpDeadline a b <;> cases cmpDeadline b a <;> simp

theorem refDue_spec (st : State V) :
    ∃ L : List (Int64 × UInt64), refDue st = L.map (·.2) ∧
      L.Pairwise (fun a b => cmpDeadline a b = .lt) ∧ ∀ e, e ∈ L ↔ DueP st e := by
  let le := fun a b => cmpDeadline a b != .gt
  let g := fun (b : UInt64 × SeriesState V) =>
    if decide (b.2.deadlineNs ≤ st.now) && !b.2.missingReported then some (b.2.deadlineNs, b.1)
    else none
  have hdue : st.table.fold (init := []) (fun acc s ss =>
      if decide (ss.deadlineNs ≤ st.now) && !ss.missingReported then (ss.deadlineNs, s) :: acc
      else acc) = (st.table.toList.filterMap g).reverse := by
    rw [Std.HashMap.fold_eq_foldl_toList, foldl_due_eq st.now, List.append_nil]
  refine ⟨((st.table.toList.filterMap g).reverse).mergeSort le, ?_, ?_, ?_⟩
  · simp only [refDue]; rw [hdue]
  · -- sorted by `le`, and second components distinct, hence strictly ascending
    have hs := List.pairwise_mergeSort (le := le) cmpDeadline_le_trans cmpDeadline_le_total
      ((st.table.toList.filterMap g).reverse)
    have hd : ((st.table.toList.filterMap g).reverse).Pairwise (fun a b => a.2 ≠ b.2) := by
      rw [List.pairwise_reverse, List.pairwise_filterMap]
      refine (Std.HashMap.distinct_keys_toList (m := st.table)).imp ?_
      intro a b hab x hx y hy
      simp only [g] at hx hy
      split at hx <;> split at hy <;> simp at hx hy
      subst hx hy
      intro e; simp at e; simp [e] at hab
    have hd' := (List.mergeSort_perm _ le).pairwise_iff
      (R := fun a b : Int64 × UInt64 => a.2 ≠ b.2) (fun h e => h e.symm) |>.mpr hd
    refine (hs.and hd').imp ?_
    rintro a b ⟨h1, h2⟩
    have hne : cmpDeadline a b ≠ .eq := by
      intro e; exact h2 (by rw [LawfulEqCmp.eq_of_compare e])
    revert h1 hne; simp only [le]; cases cmpDeadline a b <;> simp
  · intro e
    rw [List.mem_mergeSort, List.mem_reverse, List.mem_filterMap]
    constructor
    · rintro ⟨⟨k, ss⟩, hm, hg⟩
      simp only [g] at hg
      split at hg
      · rename_i hc
        simp at hg; subst hg
        simp only [Bool.and_eq_true, decide_eq_true_eq, Bool.not_eq_true'] at hc
        exact ⟨ss, Std.HashMap.mem_toList_iff_getElem?_eq_some.mp hm, rfl, hc.2, hc.1⟩
      · cases hg
    · rintro ⟨ss, h1, h2, h3, h4⟩
      refine ⟨(e.2, ss), Std.HashMap.mem_toList_iff_getElem?_eq_some.mpr h1, ?_⟩
      simp only [g, h2, h3, h4, decide_true, Bool.not_false, Bool.and_self, ite_true]

/-! ## The index invariant and one firing -/

/-- The index holds exactly `(deadline_ns, s)` for every live series not reported missing. -/
def IndexInv (st : State V) : Prop :=
  ∀ e : Int64 × UInt64, e ∈ st.index ↔
    ∃ ss, st.table[e.2]? = some ss ∧ ss.deadlineNs = e.1 ∧ ss.missingReported = false

/-- `(deadline, s)` is live, not reported missing, and not yet due. -/
def WaitP (st : State V) (e : Int64 × UInt64) : Prop :=
  ∃ ss, st.table[e.2]? = some ss ∧ ss.deadlineNs = e.1 ∧ ss.missingReported = false ∧
    ¬ e.1 ≤ st.now

theorem emitHeld_dl (cfg : Config V) (now : Int64) (k : UInt64) (ss : SeriesState V) :
    (emitHeld cfg now k ss).1.deadlineNs = ss.deadlineNs ∧
    (emitHeld cfg now k ss).1.missingReported = ss.missingReported := by
  unfold emitHeld; split <;> simp

theorem fireOne_fields (cfg : Config V) (st : State V) (s : UInt64) :
    (fireOne cfg st s).1.now = st.now ∧ (fireOne cfg st s).1.index = st.index ∧
    (fireOne cfg st s).1.referenceStaleness = st.referenceStaleness := by
  unfold fireOne; split
  · simp
  · split <;> simp

/-- Firing one series changes no other series, and makes that series no longer due. -/
theorem fireOne_preds (cfg : Config V) (st : State V) (s : UInt64) (e : Int64 × UInt64) :
    (WaitP (fireOne cfg st s).1 e ↔ WaitP st e) ∧
    (DueP (fireOne cfg st s).1 e ↔ DueP st e ∧ e.2 ≠ s) := by
  have hn := (fireOne_fields cfg st s).1
  unfold WaitP DueP at *
  rw [hn]
  unfold fireOne
  split
  · rename_i hnone
    refine ⟨Iff.rfl, ⟨fun h => ⟨h, ?_⟩, fun h => h.1⟩⟩
    rintro rfl; obtain ⟨ss, h1, _⟩ := h; rw [hnone] at h1; cases h1
  · rename_i ss hss
    split
    · rename_i hdue
      simp only [Bool.and_eq_true, decide_eq_true_eq, Bool.not_eq_true'] at hdue
      dsimp only
      rw [getElem?_insert_eq]
      have hd := emitHeld_dl cfg st.now s (flushPending cfg st.now ss).1
      rw [flushPending_fst] at hd
      by_cases hk : s = e.2
      · rw [ite_eq_left hk]
        subst hk
        constructor
        · constructor
          · rintro ⟨_, h1, -, h3, -⟩; cases h1; simp at h3
          · rintro ⟨ss', h1, h2, -, h4⟩; rw [hss] at h1; cases h1
            exact absurd (h2 ▸ hdue.1) h4
        · constructor
          · rintro ⟨_, h1, -, h3, -⟩; cases h1; simp at h3
          · rintro ⟨-, h⟩; exact absurd rfl h
      · rw [ite_eq_right hk]
        exact ⟨Iff.rfl, ⟨fun h => ⟨h, fun e' => hk e'.symm⟩, fun h => h.1⟩⟩
    · rename_i hnd
      refine ⟨Iff.rfl, ⟨fun h => ⟨h, ?_⟩, fun h => h.1⟩⟩
      rintro rfl; obtain ⟨ss', h1, h2, h3, h4⟩ := h; rw [hss] at h1; cases h1
      apply hnd; simp [h2, h3, h4]

theorem forEachSeries_fireOne_fields (cfg : Config V) : ∀ (l : List UInt64) (st : State V),
    (forEachSeries (fireOne cfg) st l).1.now = st.now ∧
    (forEachSeries (fireOne cfg) st l).1.index = st.index ∧
    (forEachSeries (fireOne cfg) st l).1.referenceStaleness = st.referenceStaleness
  | [], _ => ⟨rfl, rfl, rfl⟩
  | s :: rest, st => by
    obtain ⟨a, b, c⟩ := forEachSeries_fireOne_fields cfg rest (fireOne cfg st s).1
    obtain ⟨a', b', c'⟩ := fireOne_fields cfg st s
    exact ⟨a.trans a', b.trans b', c.trans c'⟩

/-- Firing every due series restores the invariant on an index holding exactly the waiting
entries. -/
theorem forEachSeries_fireOne_inv (cfg : Config V) : ∀ (l : List UInt64) (st : State V),
    (∀ e, e ∈ st.index ↔ WaitP st e) → (∀ e, DueP st e → e.2 ∈ l) →
    IndexInv (forEachSeries (fireOne cfg) st l).1
  | [], st, h1, h2 => by
    intro e
    simp only [forEachSeries]
    rw [h1]
    constructor
    · rintro ⟨ss, a, b, c, -⟩; exact ⟨ss, a, b, c⟩
    · rintro ⟨ss, a, b, c⟩
      refine ⟨ss, a, b, c, fun hle => ?_⟩
      exact List.not_mem_nil (h2 e ⟨ss, a, b, c, hle⟩)
  | s :: rest, st, h1, h2 => by
    apply forEachSeries_fireOne_inv cfg rest
    · intro e
      rw [(fireOne_fields cfg st s).2.1, (fireOne_preds cfg st s e).1]; exact h1 e
    · intro e he
      obtain ⟨hd, hne⟩ := (fireOne_preds cfg st s e).2.mp he
      rcases List.mem_cons.mp (h2 e hd) with h | h
      · exact absurd h hne
      · exact h

theorem refDue_eq_nil (st : State V) (h : ∀ e, ¬ DueP st e) : refDue st = [] := by
  obtain ⟨L, h1, -, h3⟩ := refDue_spec st
  rw [h1]
  cases L with
  | nil => rfl
  | cons x _ => exact absurd ((h3 x).mp List.mem_cons_self) (h x)

theorem mem_refDue (st : State V) (e : Int64 × UInt64) (h : DueP st e) : e.2 ∈ refDue st := by
  obtain ⟨L, h1, -, h3⟩ := refDue_spec st
  rw [h1]; exact List.mem_map_of_mem ((h3 e).mpr h)

theorem dueP_iff_index (st : State V) (hi : IndexInv st) (e : Int64 × UInt64) :
    DueP st e ↔ e ∈ st.index ∧ e.1 ≤ st.now := by
  rw [hi]
  constructor
  · rintro ⟨ss, a, b, c, d⟩; exact ⟨⟨ss, a, b, c⟩, d⟩
  · rintro ⟨⟨ss, a, b, c⟩, d⟩; exact ⟨ss, a, b, c, d⟩

theorem waitP_iff_index (st : State V) (hi : IndexInv st) (e : Int64 × UInt64) :
    WaitP st e ↔ e ∈ st.index ∧ ¬ e.1 ≤ st.now := by
  rw [hi]
  constructor
  · rintro ⟨ss, a, b, c, d⟩; exact ⟨⟨ss, a, b, c⟩, d⟩
  · rintro ⟨⟨ss, a, b, c⟩, d⟩; exact ⟨ss, a, b, c, d⟩

/-- **Firing order (6.1).** In index mode, under the index invariant, `fireStaleness` fires
exactly the reference list `refDue` (every due series, ascending `(deadline_ns, series)`), and
leaves in the index exactly the entries not yet due. -/
theorem fireStaleness_index (cfg : Config V) (st : State V) (hi : IndexInv st)
    (hr : st.referenceStaleness = false) :
    ∃ idx : DeadlineIndex, (∀ e, e ∈ idx ↔ WaitP st e) ∧
      fireStaleness cfg st = forEachSeries (fireOne cfg) { st with index := idx } (refDue st) := by
  have nodue : (∀ e ∈ st.index, ¬ e.1 ≤ st.now) →
      ∃ idx : DeadlineIndex, (∀ e, e ∈ idx ↔ WaitP st e) ∧
        (st, ([] : List (Record V))) =
          forEachSeries (fireOne cfg) { st with index := idx } (refDue st) := by
    intro h
    refine ⟨st.index, fun e => ?_, ?_⟩
    · rw [waitP_iff_index st hi]
      exact ⟨fun he => ⟨he, h e he⟩, fun he => he.1⟩
    · rw [refDue_eq_nil st (fun e he => by
        have := (dueP_iff_index st hi e).mp he; exact h e this.1 this.2)]
      rfl
  unfold fireStaleness
  rw [ite_eq_right (show ¬ st.referenceStaleness = true by simp [hr])]
  split
  · rename_i m hmin
    have hmin' := (TreeSet.min?_eq_some_iff_mem_and_forall).mp hmin
    split
    · obtain ⟨L, h1, h2, h3, h4⟩ := collectDue_spec st.now st.index.size st.index [] (Nat.le_refl _)
      obtain ⟨L', g1, g2, g3⟩ := refDue_spec st
      have hL : L = L' := eq_of_strict_of_mem_iff h2 g2 (fun e => by
        rw [h3, g3, dueP_iff_index st hi])
      refine ⟨(collectDue st.now st.index.size st.index []).1, fun e => ?_, ?_⟩
      · rw [h4, waitP_iff_index st hi]
      · dsimp only; rw [h1, g1, hL]; rfl
    · rename_i hgt
      apply nodue
      intro e he hle
      apply hgt; simp only [decide_eq_true_eq]
      exact Int64.le_trans (fst_le_of_cmpDeadline (hmin'.2 e he)) hle
  · rename_i hnone
    apply nodue
    intro e he
    exact absurd he (TreeSet.isEmpty_iff_forall_not_mem.mp (TreeSet.min?_eq_none_iff.mp hnone) e)

/-- In index mode the invariant survives `fireStaleness`. -/
theorem fireStaleness_inv (cfg : Config V) (st : State V) (hi : IndexInv st)
    (hr : st.referenceStaleness = false) : IndexInv (fireStaleness cfg st).1 := by
  obtain ⟨idx, h1, h2⟩ := fireStaleness_index cfg st hi hr
  rw [h2]
  apply forEachSeries_fireOne_inv
  · exact h1
  · exact fun e he => mem_refDue st e he

/-! ## Simulation: reference mode and index mode emit the same records -/

/-- The state without the index and the staleness mode. -/
def State.forget (st : State V) : State V := { st with index := ∅, referenceStaleness := false }

/-- `f` reads neither the index nor the staleness mode. -/
def Resp (f : State V → State V × List (Record V)) : Prop :=
  ∀ a b : State V, a.forget = b.forget → (f a).2 = (f b).2 ∧ (f a).1.forget = (f b).1.forget

theorem forget_eq {a b : State V} (h : a.forget = b.forget) :
    ∃ i r, a = { b with index := i, referenceStaleness := r } := by
  refine ⟨a.index, a.referenceStaleness, ?_⟩
  cases a; cases b; simp only [State.forget, State.mk.injEq] at h ⊢; simp [h]

theorem resp_forEachSeries (f : State V → UInt64 → State V × List (Record V))
    (hf : ∀ s, Resp (f · s)) : ∀ l, Resp (fun st => forEachSeries f st l)
  | [] => fun _ _ h => ⟨rfl, h⟩
  | s :: rest => fun a b h => by
    obtain ⟨h1, h2⟩ := hf s a b h
    obtain ⟨g1, g2⟩ := resp_forEachSeries f hf rest _ _ h2
    simp only [forEachSeries]; exact ⟨by rw [h1, g1], g2⟩

theorem resp_fireOne (cfg : Config V) (s : UInt64) : Resp (fireOne cfg · s) := by
  intro a b h
  obtain ⟨i, r, rfl⟩ := forget_eq h
  unfold fireOne
  dsimp only
  split
  · exact ⟨rfl, rfl⟩
  · split <;> exact ⟨rfl, rfl⟩

theorem resp_flushSeries (cfg : Config V) (s : UInt64) : Resp (flushSeries cfg · s) := by
  intro a b h
  obtain ⟨i, r, rfl⟩ := forget_eq h
  unfold flushSeries
  dsimp only
  split <;> exact ⟨rfl, rfl⟩

theorem resp_retire (cfg : Config V) (s : UInt64) : Resp (retire cfg · s) := by
  intro a b h
  obtain ⟨i, r, rfl⟩ := forget_eq h
  unfold retire
  dsimp only
  split <;> exact ⟨rfl, rfl⟩

theorem resp_flush (cfg : Config V) : Resp (flush cfg) := by
  intro a b h
  obtain ⟨i, r, rfl⟩ := forget_eq h
  exact resp_forEachSeries _ (resp_flushSeries cfg) _ _ _ h

theorem resp_observeSeries (cfg : Config V) (smp : Sample V) (ss : SeriesState V) :
    Resp (observeSeries cfg · smp ss) := by
  intro a b h
  obtain ⟨i, r, rfl⟩ := forget_eq h
  unfold observeSeries rollGlobal
  dsimp only
  split <;> exact ⟨rfl, rfl⟩

/-- `observe` is staleness, then (revision 7) the lazy retire of a cluster member's own state,
then the cap check and the per-series update for the keyed sample (`observeRest`, Model.lean). -/
theorem observe_eq (cfg : Config V) (st : State V) (smp : Sample V) :
    observe cfg st smp =
      let r := fireStaleness cfg { st with now := max st.now smp.arrivalNs }
      let r1 := clusterRetire cfg r.1 smp
      ((observeRest cfg (smp.keyed cfg) r1.1).1,
        r.2 ++ r1.2 ++ (observeRest cfg (smp.keyed cfg) r1.1).2) := rfl

theorem resp_clusterRetire (cfg : Config V) (smp : Sample V) :
    Resp (clusterRetire cfg · smp) := by
  intro a b h
  show (clusterRetire cfg a smp).2 = (clusterRetire cfg b smp).2 ∧
    (clusterRetire cfg a smp).1.forget = (clusterRetire cfg b smp).1.forget
  by_cases hc : cfg.rep smp.series = smp.series
  · have e : ∀ x : State V, clusterRetire cfg x smp = (x, []) := fun x => by
      simp [clusterRetire, hc]
    rw [e, e]; exact ⟨rfl, h⟩
  · have e : ∀ x : State V, clusterRetire cfg x smp = retire cfg x smp.series := fun x => by
      simp [clusterRetire, hc]
    rw [e, e]; exact resp_retire cfg smp.series a b h

theorem resp_observeRest (cfg : Config V) (smp : Sample V) : Resp (observeRest cfg smp) := by
  intro a b h
  have hs := fun ss => resp_observeSeries cfg smp ss a b h
  obtain ⟨i, r, rfl⟩ := forget_eq h
  unfold observeRest
  dsimp only
  split
  · split
    · exact ⟨rfl, rfl⟩
    · exact hs _
  · exact hs _

/-! ### The staleness mode is never changed -/

theorem rs_forEachSeries (f : State V → UInt64 → State V × List (Record V))
    (hf : ∀ st s, (f st s).1.referenceStaleness = st.referenceStaleness) :
    ∀ l st, (forEachSeries f st l).1.referenceStaleness = st.referenceStaleness
  | [], _ => rfl
  | s :: rest, st => (rs_forEachSeries f hf rest _).trans (hf st s)

theorem rs_flush (cfg : Config V) (st : State V) :
    (flush cfg st).1.referenceStaleness = st.referenceStaleness := by
  apply rs_forEachSeries
  intro st s; unfold flushSeries; split <;> rfl

theorem rs_retire (cfg : Config V) (st : State V) (s : UInt64) :
    (retire cfg st s).1.referenceStaleness = st.referenceStaleness := by
  unfold retire; split <;> rfl

theorem rs_clusterRetire (cfg : Config V) (st : State V) (smp : Sample V) :
    (clusterRetire cfg st smp).1.referenceStaleness = st.referenceStaleness := by
  unfold clusterRetire; split
  · rfl
  · exact rs_retire cfg st smp.series

theorem rs_observeRest (cfg : Config V) (smp : Sample V) (st : State V) :
    (observeRest cfg smp st).1.referenceStaleness = st.referenceStaleness := by
  unfold observeRest observeSeries rollGlobal
  split
  · split
    · rfl
    · dsimp only; split <;> rfl
  · dsimp only; split <;> rfl

/-! ### The index invariant is preserved -/

theorem ladder_missing (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64)
    (smp : Sample V) (flags : Flags) (lag : Nat) (ss : SeriesState V) :
    (ladder cfg sc now arr smp flags lag ss).1.missingReported = ss.missingReported := by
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

theorem processSeries_missing (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) :
    (processSeries cfg sc now gc smp ss0).ss.missingReported = false := by
  simp only [processSeries]
  rw [ladder_missing]
  simp [updateState]

theorem observeSeries_inv (cfg : Config V) (st : State V) (smp : Sample V) (ss : SeriesState V)
    (hi : IndexInv st)
    (hss : ∀ e, e ∈ st.index → e.2 = smp.series → e = (ss.deadlineNs, smp.series)) :
    IndexInv (observeSeries cfg st smp ss).1 := by
  have hrt : (rollGlobal cfg st).table = st.table ∧ (rollGlobal cfg st).index = st.index := by
    unfold rollGlobal; dsimp only; split <;> exact ⟨rfl, rfl⟩
  have hm := processSeries_missing cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
    (rollGlobal cfg st).globalWindowCount smp ss
  unfold observeSeries
  dsimp only
  generalize processSeries cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
    (rollGlobal cfg st).globalWindowCount smp ss = R at hm ⊢
  rw [hrt.1, hrt.2]
  intro e
  simp only [TreeSet.mem_insert, TreeSet.mem_erase, Ne, LawfulEqCmp.compare_eq_iff_eq,
    getElem?_insert_eq]
  by_cases hk : smp.series = e.2
  · rw [ite_eq_left hk]
    constructor
    · rintro (h | ⟨h1, h2⟩)
      · subst h; exact ⟨R.ss, rfl, rfl, hm⟩
      · exact absurd (hss e h2 hk.symm).symm h1
    · rintro ⟨_, h1, h2, -⟩
      cases h1; left; exact Prod.ext h2 hk
  · rw [ite_eq_right hk]
    constructor
    · rintro (h | ⟨-, h2⟩)
      · subst h; exact absurd rfl hk
      · exact (hi e).mp h2
    · intro h
      right
      refine ⟨fun h' => hk ?_, (hi e).mpr h⟩
      rw [← h']

theorem observeRest_inv (cfg : Config V) (smp : Sample V) (st : State V) (hi : IndexInv st) :
    IndexInv (observeRest cfg smp st).1 := by
  unfold observeRest
  split
  · rename_i hnone
    split
    · exact hi
    · apply observeSeries_inv cfg st smp _ hi
      intro e he hk
      obtain ⟨ss, h1, -⟩ := (hi e).mp he
      rw [hk, hnone] at h1; cases h1
  · rename_i ss hss
    apply observeSeries_inv cfg st smp _ hi
    intro e he hk
    obtain ⟨ss', h1, h2, -⟩ := (hi e).mp he
    rw [hk, hss] at h1; cases h1
    exact Prod.ext h2.symm hk

theorem flushSeries_inv (cfg : Config V) (st : State V) (s : UInt64) (hi : IndexInv st) :
    IndexInv (flushSeries cfg st s).1 := by
  unfold flushSeries
  split
  · exact hi
  · rename_i ss hss
    dsimp only
    have hd : (emitHeld cfg st.now s (flushPending cfg st.now ss).1).1.deadlineNs =
          ss.deadlineNs ∧
        (emitHeld cfg st.now s (flushPending cfg st.now ss).1).1.missingReported =
          ss.missingReported := by
      rw [(emitHeld_dl ..).1, (emitHeld_dl ..).2, flushPending_fst]; exact ⟨rfl, rfl⟩
    intro e
    show e ∈ st.index ↔ _
    rw [hi e, getElem?_insert_eq]
    by_cases hk : s = e.2
    · rw [ite_eq_left hk]; subst hk; rw [hss]
      constructor
      · rintro ⟨_, h1, h2, h3⟩; cases h1
        exact ⟨_, rfl, by rw [hd.1]; exact h2, by rw [hd.2]; exact h3⟩
      · rintro ⟨_, h1, h2, h3⟩; cases h1
        exact ⟨_, rfl, by rw [← hd.1]; exact h2, by rw [← hd.2]; exact h3⟩
    · rw [ite_eq_right hk]

theorem forEachSeries_flushSeries_inv (cfg : Config V) : ∀ (l : List UInt64) (st : State V),
    IndexInv st → IndexInv (forEachSeries (flushSeries cfg) st l).1
  | [], _, h => h
  | s :: rest, st, h =>
    forEachSeries_flushSeries_inv cfg rest _ (flushSeries_inv cfg st s h)

theorem flush_inv (cfg : Config V) (st : State V) (hi : IndexInv st) :
    IndexInv (flush cfg st).1 := forEachSeries_flushSeries_inv cfg _ st hi

theorem retire_inv (cfg : Config V) (st : State V) (s : UInt64) (hi : IndexInv st) :
    IndexInv (retire cfg st s).1 := by
  unfold retire
  split
  · exact hi
  · rename_i ss hss
    dsimp only
    intro e
    show e ∈ st.index.erase (ss.deadlineNs, s) ↔ _
    rw [TreeSet.mem_erase, Ne, LawfulEqCmp.compare_eq_iff_eq, hi e, getElem?_erase_eq]
    by_cases hk : s = e.2
    · rw [ite_eq_left hk]
      simp only [reduceCtorEq, false_and, exists_false, iff_false, not_and]
      rintro h ⟨ss', h1, h2, -⟩
      rw [← hk, hss] at h1; cases h1
      exact h (Prod.ext h2 hk)
    · rw [ite_eq_right hk]
      exact ⟨fun h => h.2, fun h => ⟨fun e' => hk (by rw [← e']), h⟩⟩

theorem clusterRetire_inv (cfg : Config V) (st : State V) (smp : Sample V) (hi : IndexInv st) :
    IndexInv (clusterRetire cfg st smp).1 := by
  unfold clusterRetire; split
  · exact hi
  · exact retire_inv cfg st smp.series hi

/-- **No stale index entry after `retire`** (in index mode, under the invariant). -/
theorem retire_no_stale (cfg : Config V) (st : State V) (k : UInt64) (hi : IndexInv st)
    (d : Int64) : (d, k) ∉ (retire cfg st k).1.index := by
  intro h
  obtain ⟨ss, h1, -⟩ := (retire_inv cfg st k hi (d, k)).mp h
  rw [retire_table] at h1; simp at h1

/-! ### The simulation -/

/-- `a` runs in reference mode, `b` in index mode; they agree on everything but the index, and
`b`'s index satisfies the invariant. -/
def Sim (a b : State V) : Prop :=
  a.forget = b.forget ∧ a.referenceStaleness = true ∧ b.referenceStaleness = false ∧ IndexInv b

theorem sim_fireStaleness (cfg : Config V) (a b : State V) (h : Sim a b) :
    (fireStaleness cfg a).2 = (fireStaleness cfg b).2 ∧
      Sim (fireStaleness cfg a).1 (fireStaleness cfg b).1 := by
  obtain ⟨hf, ha, hb, hi⟩ := h
  obtain ⟨idx, hidx, heq⟩ := fireStaleness_index cfg b hi hb
  have hinv := fireStaleness_inv cfg b hi hb
  have hA : fireStaleness cfg a = forEachSeries (fireOne cfg) a (refDue a) := by
    unfold fireStaleness; rw [ite_eq_left ha]
  have hR : refDue a = refDue b := by obtain ⟨i, r, rfl⟩ := forget_eq hf; rfl
  rw [heq] at hinv ⊢
  rw [hA, hR]
  have := resp_forEachSeries _ (resp_fireOne cfg) (refDue b) a { b with index := idx }
    (by rw [hf]; rfl)
  refine ⟨this.1, this.2, ?_, ?_, hinv⟩
  · rw [(forEachSeries_fireOne_fields ..).2.2]; exact ha
  · rw [(forEachSeries_fireOne_fields ..).2.2]; exact hb

theorem sim_clusterRetire (cfg : Config V) (smp : Sample V) (a b : State V) (h : Sim a b) :
    (clusterRetire cfg a smp).2 = (clusterRetire cfg b smp).2 ∧
      Sim (clusterRetire cfg a smp).1 (clusterRetire cfg b smp).1 := by
  obtain ⟨hf, ha, hb, hi⟩ := h
  obtain ⟨o1, f1⟩ := resp_clusterRetire cfg smp a b hf
  exact ⟨o1, f1, by rw [rs_clusterRetire]; exact ha, by rw [rs_clusterRetire]; exact hb,
    clusterRetire_inv cfg b smp hi⟩

theorem sim_now (a b : State V) (h : Sim a b) (t : Int64) :
    Sim { a with now := max a.now t } { b with now := max b.now t } := by
  obtain ⟨hf, ha, hb, hi⟩ := h
  refine ⟨?_, ha, hb, hi⟩
  obtain ⟨i, r, rfl⟩ := forget_eq hf
  rfl

theorem sim_step (a b : State V) (h : Sim a b) (cfg : Config V) (e : Event V) :
    (step (cfg, a) e).1.1 = (step (cfg, b) e).1.1 ∧ (step (cfg, a) e).2 = (step (cfg, b) e).2 ∧
      Sim (step (cfg, a) e).1.2 (step (cfg, b) e).1.2 := by
  cases e with
  | config c =>
    simp only [step]
    split
    · exact ⟨by first | trivial | rfl, rfl, h⟩
    · obtain ⟨hf, ha, hb, hi⟩ := h
      refine ⟨by first | trivial | rfl, rfl, ?_, ha, hb, hi⟩
      obtain ⟨i, r, rfl⟩ := forget_eq hf
      rfl
  | sample smp =>
    simp only [step]
    rw [observe_eq, observe_eq]
    dsimp only
    obtain ⟨o1, h2⟩ := sim_fireStaleness cfg _ _ (sim_now a b h smp.arrivalNs)
    obtain ⟨c1, h3⟩ := sim_clusterRetire cfg smp _ _ h2
    obtain ⟨o2, f2⟩ := resp_observeRest cfg (smp.keyed cfg) _ _ h3.1
    refine ⟨by first | trivial | rfl, by rw [o1, c1, o2], f2, ?_, ?_,
      observeRest_inv cfg _ _ h3.2.2.2⟩
    · rw [rs_observeRest]; exact h3.2.1
    · rw [rs_observeRest]; exact h3.2.2.1
  | tick t =>
    simp only [step, tick]
    obtain ⟨o1, h2⟩ := sim_fireStaleness cfg _ _ (sim_now a b h t)
    exact ⟨by first | trivial | rfl, o1, h2⟩
  | flush =>
    simp only [step]
    obtain ⟨hf, ha, hb, hi⟩ := h
    obtain ⟨o1, f1⟩ := resp_flush cfg a b hf
    exact ⟨by first | trivial | rfl, o1, f1, by rw [rs_flush]; exact ha, by rw [rs_flush]; exact hb,
      flush_inv cfg b hi⟩
  | retire k =>
    simp only [step]
    obtain ⟨hf, ha, hb, hi⟩ := h
    obtain ⟨o1, f1⟩ := resp_retire cfg k a b hf
    exact ⟨by first | trivial | rfl, o1, f1, by rw [rs_retire]; exact ha, by rw [rs_retire]; exact hb,
      retire_inv cfg b k hi⟩

theorem sim_runEvents : ∀ (evs : List (Event V)) (cfg : Config V) (a b : State V), Sim a b →
    (runEvents (cfg, a) evs).1.1 = (runEvents (cfg, b) evs).1.1 ∧
    (runEvents (cfg, a) evs).2 = (runEvents (cfg, b) evs).2 ∧
    Sim (runEvents (cfg, a) evs).1.2 (runEvents (cfg, b) evs).1.2
  | [], _, _, _, h => ⟨rfl, rfl, h⟩
  | e :: rest, cfg, a, b, h => by
    obtain ⟨c1, o1, h1⟩ := sim_step a b h cfg e
    simp only [runEvents]
    have := sim_runEvents rest (step (cfg, a) e).1.1 _ _ h1
    have eA : (step (cfg, a) e).1 = ((step (cfg, a) e).1.1, (step (cfg, a) e).1.2) := rfl
    have eB : (step (cfg, b) e).1 = ((step (cfg, a) e).1.1, (step (cfg, b) e).1.2) := by
      rw [c1]
    rw [eA, eB]
    exact ⟨this.1, by rw [o1, this.2.1], this.2.2⟩

theorem sim_init : Sim (State.init true : State V) (State.init false) := by
  refine ⟨rfl, rfl, rfl, fun e => ?_⟩
  simp [State.init]

/-- **Open property 1, closed.** Over any event stream, the run whose staleness is computed by
the reference definition (scan the table, sort by `(deadline_ns, series)`) and the run that uses
the `TreeSet` index emit identical records. -/
theorem staleness_index_eq_ref (cfg : Config V) (evs : List (Event V)) :
    (runEvents (cfg, State.init true) evs).2 = (runEvents (cfg, State.init false) evs).2 :=
  (sim_runEvents evs cfg _ _ sim_init).2.1

/-- In index mode the index invariant holds in every reachable state. -/
theorem index_inv_reachable (cfg : Config V) (evs : List (Event V)) :
    IndexInv (runEvents (cfg, State.init false) evs).1.2 :=
  (sim_runEvents evs cfg _ _ sim_init).2.2.2.2.2

/-- In every reachable index-mode state, `fireStaleness` fires exactly `refDue`: every due
series, in ascending `(deadline_ns, series)` order. -/
theorem fireStaleness_reachable (cfg cfg' : Config V) (evs : List (Event V)) :
    let st := (runEvents (cfg, State.init false) evs).1.2
    ∃ idx : DeadlineIndex, (∀ e, e ∈ idx ↔ WaitP st e) ∧
      fireStaleness cfg' st =
        forEachSeries (fireOne cfg') { st with index := idx } (refDue st) :=
  fireStaleness_index cfg' _ (index_inv_reachable cfg evs)
    ((sim_runEvents evs cfg _ _ sim_init).2.2.2.2.1)

/-- After `retire k` in any index-mode stream, no index entry for `k` remains. -/
theorem retire_no_stale_reachable (cfg : Config V) (evs : List (Event V)) (k : UInt64)
    (d : Int64) :
    (d, k) ∉ (runEvents (cfg, State.init false) (evs ++ [.retire k])).1.2.index := by
  rw [runEvents_append]
  simp only [runEvents, step, List.append_nil]
  exact retire_no_stale _ _ k (index_inv_reachable cfg evs) d

end Plausibility
