import PlausibilitySpec.Proofs.Bounds
/-!
# Open property 2: member conservation

The ghost members are conserved as a multiset. Per series `s`, over any event stream from the
initial state, the samples carried by the members of the emitted records of `s`, together with
the samples still pending or held for `s`, are a permutation of the samples of `s` received
(`member_conservation`). Since revision 7, "of `s`" means of effective series `s`: a sample whose
id the table in force maps to a cluster is received, keyed, for its representative. After a final `flush()` nothing is pending, so the emitted records'
members are exactly the received samples (`members_after_flush`). Each sample therefore reaches
exactly one emitted record, unchanged, which is the multiset form of properties 1 and 5.

The proof mirrors `Accounting.lean` with `List.Perm` in place of counts: each stage of the
per-sample procedure is shown to move members between the pending record, the held samples and
the emitted records without creating, losing or altering any (`MStage`), and the ladder adds the
observed sample exactly once.
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open List (Perm)
local infixl:50 " ~ " => List.Perm

/-! ## Members of records and of the state -/

def Pending.members : Pending V → List (Member V)
  | .none => []
  | .run r => r.members
  | .summary x => x.members

/-- The members a series still holds: its pending record's, then its held samples. -/
def SeriesState.pmem (ss : SeriesState V) : List (Member V) :=
  ss.pending.members ++ ss.heldMembers

def tmem (t : Std.HashMap UInt64 (SeriesState V)) (s : UInt64) : List (Member V) :=
  match t[s]? with
  | none => []
  | some ss => ss.pmem

/-- All members of a list of records. -/
def allM (rs : List (Record V)) : List (Member V) := rs.flatMap Record.members

/-- The members of the records of series `s`. -/
def memb (s : UInt64) (rs : List (Record V)) : List (Member V) :=
  rs.flatMap fun r => if r.series = s then r.members else []

@[simp] theorem allM_nil : allM ([] : List (Record V)) = [] := rfl
@[simp] theorem allM_append (a b : List (Record V)) : allM (a ++ b) = allM a ++ allM b := by
  simp [allM]
@[simp] theorem allM_singleton (r : Record V) : allM [r] = r.members := by simp [allM]
@[simp] theorem memb_nil (s : UInt64) : memb s ([] : List (Record V)) = [] := rfl
@[simp] theorem memb_append (s : UInt64) (a b : List (Record V)) :
    memb s (a ++ b) = memb s a ++ memb s b := by simp [memb]

theorem memb_of_series {k : UInt64} {out : List (Record V)} (h : ∀ r ∈ out, r.series = k)
    (s : UInt64) : memb s out = if k = s then allM out else [] := by
  induction out with
  | nil => simp
  | cons r rs ih =>
    have hr := h r List.mem_cons_self
    have ih' := ih (fun r' h' => h r' (List.mem_cons_of_mem _ h'))
    have e1 : memb s (r :: rs) = (if r.series = s then r.members else []) ++ memb s rs := by
      simp [memb]
    have e2 : allM (r :: rs) = r.members ++ allM rs := by simp [allM]
    rw [e1, e2, ih', hr]
    by_cases hk : k = s <;> simp [hk]

theorem tmem_insert (t : Std.HashMap UInt64 (SeriesState V)) (k s : UInt64) (v : SeriesState V) :
    tmem (t.insert k v) s = if k = s then v.pmem else tmem t s := by
  unfold tmem; rw [getElem?_insert_eq]; by_cases h : k = s <;> simp [h]

theorem tmem_erase (t : Std.HashMap UInt64 (SeriesState V)) (k s : UInt64) :
    tmem (t.erase k) s = if k = s then [] else tmem t s := by
  unfold tmem; rw [getElem?_erase_eq]; by_cases h : k = s <;> simp [h]

/-! ## Permutation helpers -/

theorem perm_cons_end (m : Member V) (l : List (Member V)) : m :: l ~ l ++ [m] :=
  List.perm_append_comm (l₁ := [m]) (l₂ := l)

theorem perm_mid_end (m : Member V) (a b : List (Member V)) : a ++ m :: b ~ (a ++ b) ++ [m] :=
  List.perm_middle.trans (perm_cons_end m (a ++ b))

/-! ## Per-series stages -/

/-- A stage moves members between the series' pending/held lists and the emitted records,
adding exactly `add`. -/
def MStage (ss : SeriesState V) (r : SeriesState V × List (Record V)) (add : List (Member V)) :
    Prop :=
  allM r.2 ++ r.1.pmem ~ ss.pmem ++ add

theorem MStage.comp {ss : SeriesState V} {r1 r2 : SeriesState V × List (Record V)}
    {a1 a2 : List (Member V)} (h1 : MStage ss r1 a1) (h2 : MStage r1.1 r2 a2) :
    MStage ss (r2.1, r1.2 ++ r2.2) (a1 ++ a2) := by
  unfold MStage at *
  simp only [allM_append, List.append_assoc]
  calc allM r1.2 ++ (allM r2.2 ++ r2.1.pmem) ~ allM r1.2 ++ (r1.1.pmem ++ a2) :=
        h2.append_left _
    _ = (allM r1.2 ++ r1.1.pmem) ++ a2 := by simp
    _ ~ (ss.pmem ++ a1) ++ a2 := h1.append_right _
    _ = ss.pmem ++ (a1 ++ a2) := by simp

theorem MStage.nil (ss : SeriesState V) : MStage ss (ss, []) [] := by simp [MStage]

theorem MStage.same {ss ss' : SeriesState V} (hp : ss'.pending = ss.pending)
    (hm : ss'.heldMembers = ss.heldMembers) : MStage ss (ss', []) [] := by
  simp [MStage, SeriesState.pmem, hp, hm]

theorem MStage.of_pmem {ss ss' : SeriesState V} {r : SeriesState V × List (Record V)}
    {a : List (Member V)} (h : MStage ss' r a) (e : ss'.pmem = ss.pmem) : MStage ss r a := by
  unfold MStage at *; rw [← e]; exact h

theorem flushPending_m (cfg : Config V) (now : Int64) (ss : SeriesState V) :
    MStage ss (flushPending cfg now ss) [] := by
  unfold flushPending
  split
  · exact MStage.nil ss
  · rename_i r hp
    simp [MStage, SeriesState.pmem, Pending.members, hp, runRecord, Record.members]
  · rename_i x hp
    simp [MStage, SeriesState.pmem, Pending.members, hp, summaryRecord, Record.members]

theorem emitHeld_m (cfg : Config V) (now : Int64) (k : UInt64) (ss : SeriesState V) :
    MStage ss (emitHeld cfg now k ss) [] := by
  unfold emitHeld
  split
  · simp only [MStage, allM_singleton, runRecord, heldRun, Record.members, SeriesState.pmem,
      List.append_nil]
    exact List.perm_append_comm
  · exact MStage.nil ss

theorem setRung_m (ss : SeriesState V) (r : Rung) : MStage ss (setRung ss r, []) [] :=
  MStage.same (setRung_core ss r).1 (setRung_core ss r).2.2.2.1

theorem leaveSample_m (cfg : Config V) (now : Int64) (k : UInt64) (b : Bool)
    (ss : SeriesState V) : MStage ss (leaveSample cfg now k b ss) [] := by
  unfold leaveSample
  split
  · exact emitHeld_m cfg now k ss
  · exact MStage.nil ss

theorem rollWindow_m (cfg : Config V) (sc : SeriesConfig V) (k : UInt64) (now arr : Int64)
    (ss : SeriesState V) : MStage ss (rollWindow cfg sc k now arr ss) [] := by
  unfold rollWindow
  split
  · dsimp only
    generalize hs1 : ({ ss with prevWindowCount := _, windowCount := 0, windowStartNs := _ } :
      SeriesState V) = ss1
    have h0 : MStage ss (ss1, []) [] := by rw [← hs1]; exact MStage.same rfl rfl
    have h1 := flushPending_m cfg now ss1
    generalize flushPending cfg now ss1 = r1 at h1
    generalize Rung.max _ _ = nr
    have h2 := setRung_m r1.1 nr
    have h3 := leaveSample_m cfg now k (decide (r1.1.rung = .sample)) (setRung r1.1 nr)
    have := (h0.comp h1).comp (h2.comp h3)
    simpa using this
  · exact MStage.nil ss

theorem escalate_m (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (ss : SeriesState V) :
    MStage ss (escalate cfg sc now ss) [] := by
  unfold escalate
  dsimp only
  split
  · have h1 := flushPending_m cfg now ss
    have h2 := setRung_m (flushPending cfg now ss).1 (target sc.budget ss.windowCount)
    simpa using h1.comp h2
  · exact MStage.nil ss

theorem emitSample_m (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (smp : Sample V)
    (flags : Flags) (kept : Bool) (lag : Nat) (ss : SeriesState V) :
    MStage ss (emitSample cfg sc now smp flags kept lag ss) [⟨smp, flags⟩] := by
  simp only [MStage, emitSample, allM_singleton, sampleRecord, Record.members, SeriesState.pmem,
    List.append_nil, List.cons_append]
  exact (perm_cons_end _ _).trans
    ((List.perm_append_comm (l₁ := ss.heldMembers)).append_right _)

theorem holdSample_m (smp : Sample V) (arr : Int64) (flags : Flags) (lag : Nat)
    (ss : SeriesState V) : MStage ss (holdSample smp arr flags lag ss, []) [⟨smp, flags⟩] := by
  simp only [MStage, holdSample, allM_nil, List.nil_append, SeriesState.pmem]
  exact perm_mid_end _ _ _ |>.trans (by simp)

/-- Starting a run or summary after flushing the old pending record. -/
theorem start_m (cfg : Config V) (now : Int64) (ss : SeriesState V) (p : Pending V)
    (m : Member V) (hp : p.members = [m]) :
    MStage ss ({ (flushPending cfg now ss).1 with pending := p }, (flushPending cfg now ss).2)
      [m] := by
  have f := flushPending_m cfg now ss
  unfold MStage at f ⊢
  rw [flushPending_fst] at f ⊢
  simp only [SeriesState.pmem] at f ⊢
  rw [hp]
  have e : (Pending.none : Pending V).members = [] := rfl
  rw [e, List.nil_append, List.append_nil] at f
  rw [List.singleton_append]
  exact (perm_mid_end m _ _).trans (f.append_right _)

theorem startRun_m (cfg : Config V) (now arr : Int64) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) :
    MStage ss (startRun cfg now arr smp flags lag ss) [⟨smp, flags⟩] :=
  start_m cfg now ss _ _ (by simp [Pending.members, Run.start])

theorem startSummary_m (cfg : Config V) (now arr : Int64) (smp : Sample V) (flags : Flags)
    (lag : Nat) (ss : SeriesState V) :
    MStage ss (startSummary cfg now arr smp flags lag ss) [⟨smp, flags⟩] :=
  start_m cfg now ss _ _ (by simp [Pending.members, Summary.add, Summary.empty])

/-- Folding a sample into the pending record. -/
theorem fold_m (ss : SeriesState V) (p : Pending V) (m : Member V)
    (hp : p.members = m :: ss.pending.members) :
    MStage ss ({ ss with pending := p }, []) [m] := by
  simp only [MStage, allM_nil, List.nil_append, SeriesState.pmem, hp, List.cons_append]
  exact perm_cons_end _ _

theorem ladder_m (cfg : Config V) (sc : SeriesConfig V) (now arr : Int64) (smp : Sample V)
    (flags : Flags) (lag : Nat) (ss : SeriesState V) :
    MStage ss (ladder cfg sc now arr smp flags lag ss) [⟨smp, flags⟩] := by
  unfold ladder
  split
  · exact emitSample_m cfg sc now smp flags false lag ss
  · split
    · rename_i r hp
      split
      · exact fold_m ss _ _ (by simp [Pending.members, Run.extend, hp])
      · exact startRun_m cfg now arr smp flags lag ss
    · exact startRun_m cfg now arr smp flags lag ss
  · split
    · rename_i x hp
      split
      · exact fold_m ss _ _ (by simp [Pending.members, Summary.add, hp])
      · exact startSummary_m cfg now arr smp flags lag ss
    · exact startSummary_m cfg now arr smp flags lag ss
  · dsimp only
    have e : ({ ss with sampleCounter := (ss.sampleCounter + 1) % 4294967296 } :
        SeriesState V).pmem = ss.pmem := rfl
    split
    · exact (emitSample_m cfg sc now smp flags true lag _).of_pmem e
    · apply MStage.of_pmem _ e
      split
      · have a := emitHeld_m cfg now smp.series
          { ss with sampleCounter := (ss.sampleCounter + 1) % 4294967296 }
        have b := holdSample_m smp arr flags lag
          (emitHeld cfg now smp.series
            { ss with sampleCounter := (ss.sampleCounter + 1) % 4294967296 }).1
        simpa using a.comp b
      · exact holdSample_m smp arr flags lag _

/-- The whole per-series step adds exactly the observed sample, with its computed flags. -/
theorem processSeries_m (cfg : Config V) (sc : SeriesConfig V) (now : Int64) (gc : Nat)
    (smp : Sample V) (ss0 : SeriesState V) :
    allM (processSeries cfg sc now gc smp ss0).out ++ (processSeries cfg sc now gc smp ss0).ss.pmem
      ~ ss0.pmem ++ [⟨smp, (processSeries cfg sc now gc smp ss0).flags⟩] := by
  simp only [processSeries]
  have a := rollWindow_m cfg sc smp.series now now ss0
  generalize rollWindow cfg sc smp.series now now ss0 = r1 at a
  have a' : MStage r1.1 ({ r1.1 with windowCount := satU32 (r1.1.windowCount + 1) }, []) [] :=
    MStage.same rfl rfl
  have b := escalate_m cfg sc now { r1.1 with windowCount := satU32 (r1.1.windowCount + 1) }
  generalize escalate cfg sc now { r1.1 with windowCount := satU32 (r1.1.windowCount + 1) } = r3
    at b
  generalize hu : updateState sc r3.1 smp now _ _ = ss4
  have c : MStage r3.1 (ss4, []) [] := by rw [← hu]; exact MStage.same rfl rfl
  have d := ladder_m cfg sc now now smp
    (hotFlags cfg sc r3.1 smp now r3.1.windowCount gc) (lagMs (satSub now smp.eventNs)) ss4
  have := ((a.comp a').comp b).comp (c.comp d)
  simp only [List.append_nil, List.nil_append] at this
  exact this

/-! ## Whole-state operations -/

/-- Per series `s`: the members of the emitted records of `s` plus what `s` holds afterwards are
a permutation of what it held before plus `d s`. -/
def OpM (st : State V) (r : State V × List (Record V)) (d : UInt64 → List (Member V)) : Prop :=
  ∀ s, memb s r.2 ++ tmem r.1.table s ~ tmem st.table s ++ d s

theorem OpM.comp {st : State V} {r1 r2 : State V × List (Record V)}
    {d1 d2 : UInt64 → List (Member V)} (h1 : OpM st r1 d1) (h2 : OpM r1.1 r2 d2) :
    OpM st (r2.1, r1.2 ++ r2.2) (fun s => d1 s ++ d2 s) := by
  intro s
  simp only [memb_append, List.append_assoc]
  calc memb s r1.2 ++ (memb s r2.2 ++ tmem r2.1.table s)
        ~ memb s r1.2 ++ (tmem r1.1.table s ++ d2 s) := (h2 s).append_left _
    _ = (memb s r1.2 ++ tmem r1.1.table s) ++ d2 s := by simp
    _ ~ (tmem st.table s ++ d1 s) ++ d2 s := (h1 s).append_right _
    _ = tmem st.table s ++ (d1 s ++ d2 s) := by simp

theorem OpM.nil (st : State V) : OpM st (st, []) (fun _ => []) := by intro s; simp

/-- Replacing the state of series `k` by a stage's result. -/
theorem update_m {t : Std.HashMap UInt64 (SeriesState V)} {k : UInt64} {ss ss' : SeriesState V}
    {out : List (Record V)} {d : List (Member V)} (hold : tmem t k = ss.pmem)
    (hout : ∀ r ∈ out, r.series = k) (hs : allM out ++ ss'.pmem ~ ss.pmem ++ d) (s : UInt64) :
    memb s out ++ tmem (t.insert k ss') s ~ tmem t s ++ (if k = s then d else []) := by
  rw [memb_of_series hout, tmem_insert]
  by_cases hk : k = s
  · subst hk; simp only [ite_true]; rw [hold]; exact hs
  · simp [hk]

theorem fireOne_m (cfg : Config V) (st : State V) (k : UInt64) (h : Inv st) :
    OpM st (fireOne cfg st k) (fun _ => []) := by
  unfold fireOne
  split
  · exact OpM.nil st
  · rename_i ss hss
    dsimp only
    split
    · have hp := h k ss hss
      have o := ((flushPending_stage cfg st.now ss hp).comp
        (emitHeld_stage cfg st.now (flushPending cfg st.now ss).1
          (flushPending_stage cfg st.now ss hp).2.2)).1
      have m := (flushPending_m cfg st.now ss).comp
        (emitHeld_m cfg st.now k (flushPending cfg st.now ss).1)
      generalize (emitHeld cfg st.now k (flushPending cfg st.now ss).1) = r2 at o m ⊢
      generalize flushPending cfg st.now ss = r1 at o m ⊢
      have o' : ∀ r ∈ r1.2 ++ r2.2 ++ [missingRecord cfg st.now k ss.deadlineNs r2.1.rung],
          r.series = k := by
        intro r hr
        rcases List.mem_append.mp hr with hr | hr
        · exact (o r hr).1
        · simp only [List.mem_singleton] at hr; subst hr; rfl
      have m' : allM (r1.2 ++ r2.2 ++ [missingRecord cfg st.now k ss.deadlineNs r2.1.rung]) ++
          ({ r2.1 with missingReported := true } : SeriesState V).pmem ~ ss.pmem ++ [] := by
        have : allM [missingRecord cfg st.now k ss.deadlineNs r2.1.rung] = [] := rfl
        rw [allM_append, this, List.append_nil]
        exact m
      have hold : tmem st.table k = ss.pmem := by simp [tmem, hss]
      intro s
      have := update_m hold o' m' s
      simpa using this
    · exact OpM.nil st

theorem forEachSeries_m (f : State V → UInt64 → State V × List (Record V))
    (hf : ∀ st s, Inv st → Inv (f st s).1 ∧ OpM st (f st s) (fun _ => [])) :
    ∀ (l : List UInt64) (st : State V), Inv st →
      Inv (forEachSeries f st l).1 ∧ OpM st (forEachSeries f st l) (fun _ => [])
  | [], st, h => ⟨h, OpM.nil st⟩
  | s :: rest, st, h => by
    obtain ⟨h1, h2⟩ := hf st s h
    obtain ⟨g1, g2⟩ := forEachSeries_m f hf rest (f st s).1 h1
    refine ⟨g1, ?_⟩
    have := h2.comp g2
    simpa [forEachSeries] using this

theorem fireStaleness_m (cfg : Config V) (st : State V) (h : Inv st) :
    Inv (fireStaleness cfg st).1 ∧ OpM st (fireStaleness cfg st) (fun _ => []) := by
  have hf := forEachSeries_m _ (fun st s h => ⟨(fireOne_ok cfg st s h).1, fireOne_m cfg st s h⟩)
  unfold fireStaleness
  split
  · exact hf _ _ h
  · split
    · split
      · exact hf _ _ h
      · exact ⟨h, OpM.nil st⟩
    · exact ⟨h, OpM.nil st⟩

theorem observeSeries_m (cfg : Config V) (st : State V) (smp : Sample V) (ss : SeriesState V)
    (hold : tmem st.table smp.series = ss.pmem) (hp : SeriesOK smp.series ss) :
    ∃ f, OpM st (observeSeries cfg st smp ss)
      (fun s => if smp.series = s then [⟨smp, f⟩] else []) := by
  unfold observeSeries
  dsimp only
  refine ⟨(processSeries cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
    (rollGlobal cfg st).globalWindowCount smp ss).flags, ?_⟩
  have p1 := (processSeries_stage cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
    (rollGlobal cfg st).globalWindowCount smp ss hp).1
  have pm := processSeries_m cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
    (rollGlobal cfg st).globalWindowCount smp ss
  have hold' : tmem (rollGlobal cfg st).table smp.series = ss.pmem := by
    rw [rollGlobal_table]; exact hold
  intro s
  have := update_m hold' (fun r hr => (p1 r hr).1) pm s
  have e : tmem (rollGlobal cfg st).table s = tmem st.table s := by rw [rollGlobal_table]
  rw [e] at this
  exact this

theorem observeRest_m (cfg : Config V) (smp : Sample V) (st : State V) (h : Inv st) :
    ∃ f, OpM st (observeRest cfg smp st) (fun s => if smp.series = s then [⟨smp, f⟩] else []) := by
  unfold observeRest
  split
  · rename_i hnone
    split
    · refine ⟨Flag.UNCHECKED, fun s => ?_⟩
      show memb s [uncheckedRecord cfg smp _] ++ tmem st.table s ~ _
      have : memb s [uncheckedRecord cfg smp (lagMs (satSub st.now smp.eventNs))] =
          if smp.series = s then [⟨smp, Flag.UNCHECKED⟩] else [] := by
        by_cases hs : smp.series = s <;>
          simp [memb, uncheckedRecord, Record.series, Record.members, hs]
      rw [this]
      by_cases hs : smp.series = s
      · simp only [hs, ite_true]
        have : tmem st.table s = [] := by subst hs; simp [tmem, hnone]
        rw [this]; simp
      · simp [hs]
    · exact observeSeries_m cfg st smp _ (by simp [tmem, hnone]; rfl)
        ⟨trivial, rfl, fun m hm => (by simp [initSeries] at hm), Nat.zero_le _⟩
  · rename_i ss hss
    exact observeSeries_m cfg st smp ss (by simp [tmem, hss]) (h _ _ hss)

theorem flushSeries_m (cfg : Config V) (st : State V) (k : UInt64) (h : Inv st) :
    OpM st (flushSeries cfg st k) (fun _ => []) := by
  unfold flushSeries
  split
  · exact OpM.nil st
  · rename_i ss hss
    dsimp only
    have hp := h k ss hss
    have o := ((flushPending_stage cfg st.now ss hp).comp
      (emitHeld_stage cfg st.now (flushPending cfg st.now ss).1
        (flushPending_stage cfg st.now ss hp).2.2)).1
    have m := (flushPending_m cfg st.now ss).comp
      (emitHeld_m cfg st.now k (flushPending cfg st.now ss).1)
    have hold : tmem st.table k = ss.pmem := by simp [tmem, hss]
    intro s
    have := update_m hold (fun r hr => (o r hr).1) m s
    simpa using this

theorem flush_m (cfg : Config V) (st : State V) (h : Inv st) :
    OpM st (flush cfg st) (fun _ => []) :=
  (forEachSeries_m _ (fun st s h => ⟨(flushSeries_ok cfg st s h).1, flushSeries_m cfg st s h⟩)
    _ st h).2

theorem retire_m (cfg : Config V) (st : State V) (k : UInt64) (h : Inv st) :
    OpM st (retire cfg st k) (fun _ => []) := by
  unfold retire
  split
  · exact OpM.nil st
  · rename_i ss hss
    dsimp only
    have hp := h k ss hss
    have s1 := (flushPending_stage cfg st.now ss hp).comp
      (emitHeld_stage cfg st.now (flushPending cfg st.now ss).1
        (flushPending_stage cfg st.now ss hp).2.2)
    have m := (flushPending_m cfg st.now ss).comp
      (emitHeld_m cfg st.now k (flushPending cfg st.now ss).1)
    obtain ⟨z1, z2⟩ := emitHeld_zero cfg st.now k (flushPending cfg st.now ss).1
    have hl := s1.2.2.2.1
    have hnil : (emitHeld cfg st.now k (flushPending cfg st.now ss).1).1.heldMembers = [] := by
      apply List.eq_nil_of_length_eq_zero
      simp only at hl
      rw [hl, z1]
    have hpend : (emitHeld cfg st.now k (flushPending cfg st.now ss).1).1.pending = .none := by
      rw [z2, flushPending_fst]
    have hz : (emitHeld cfg st.now k (flushPending cfg st.now ss).1).1.pmem = [] := by
      simp only [SeriesState.pmem]
      rw [hnil, hpend]; rfl
    unfold MStage at m
    simp only at m
    rw [hz] at m; simp only [List.append_nil] at m
    intro s
    show memb s _ ++ tmem (st.table.erase k) s ~ _
    rw [tmem_erase, memb_of_series (fun r hr => (s1.1 r hr).1)]
    by_cases hk : k = s
    · subst hk; simp only [ite_true, List.append_nil]
      have : tmem st.table k = ss.pmem := by simp [tmem, hss]
      rw [this]; exact m
    · simp [hk]

/-- Revision 7: the lazy retire of a cluster member's own state moves members only. -/
theorem clusterRetire_m (cfg : Config V) (st : State V) (smp : Sample V) (h : Inv st) :
    OpM st (clusterRetire cfg st smp) (fun _ => []) := by
  unfold clusterRetire
  split
  · exact OpM.nil st
  · exact retire_m cfg st smp.series h

/-- `observe` adds exactly one member, the sample keyed by its effective series (revision 7),
to that series. -/
theorem observe_m (cfg : Config V) (st : State V) (smp : Sample V) (h : Inv st) :
    ∃ f, OpM st (observe cfg st smp)
      (fun s => if cfg.rep smp.series = s then [⟨smp.keyed cfg, f⟩] else []) := by
  rw [observe_eq]
  dsimp only
  obtain ⟨hi, hF⟩ := fireStaleness_m cfg { st with now := max st.now smp.arrivalNs } h
  generalize fireStaleness cfg { st with now := max st.now smp.arrivalNs } = r at hi hF
  have hc := clusterRetire_m cfg r.1 smp hi
  have hci := (clusterRetire_ok cfg r.1 smp hi).1
  generalize clusterRetire cfg r.1 smp = r1 at hc hci
  obtain ⟨f, hO⟩ := observeRest_m cfg (smp.keyed cfg) r1.1 hci
  refine ⟨f, ?_⟩
  have := (hF.comp hc).comp hO
  intro s
  have hk : (smp.keyed cfg).series = cfg.rep smp.series := rfl
  simpa [hk] using this s

/-! ## Event streams -/

/-- One event's samples for effective series `s` under table `c`, keyed (revision 7). -/
def recvd1 (c : Config V) (s : UInt64) : Event V → List (Sample V)
  | .sample x => if c.rep x.series = s then [x.keyed c] else []
  | _ => []

/-- The samples received for effective series `s` in an event list, in order, each keyed by its
effective series (revision 7: the representative of its id in the table in force when it
arrives), starting with table `c` and following the tables the stream installs. -/
def recvd (c : Config V) (s : UInt64) : List (Event V) → List (Sample V)
  | [] => []
  | e :: rest => recvd1 c s e ++ recvd (c.next e) s rest

theorem recvd_append_flush (s : UInt64) : ∀ (c : Config V) (evs : List (Event V)),
    recvd c s (evs ++ [.flush]) = recvd c s evs
  | c, [] => by simp [recvd, recvd1]
  | c, e :: rest => by
    simp only [List.cons_append, recvd]
    rw [recvd_append_flush s (c.next e) rest]

theorem opM_samples {st : State V} {r : State V × List (Record V)}
    {d : UInt64 → List (Member V)} (h : OpM st r d) (s : UInt64) :
    (memb s r.2 ++ tmem r.1.table s).map (·.sample) ~
      (tmem st.table s).map (·.sample) ++ (d s).map (·.sample) := by
  have := (h s).map (·.sample)
  simpa using this

theorem step_m (cs : Config V × State V) (e : Event V) (h : Inv cs.2) (s : UInt64) :
    (memb s (step cs e).2 ++ tmem (step cs e).1.2.table s).map (·.sample) ~
      (tmem cs.2.table s).map (·.sample) ++ recvd1 cs.1 s e := by
  cases e with
  | config c =>
    simp only [step]
    split <;> simp [recvd1]
  | sample x =>
    obtain ⟨f, hO⟩ := observe_m cs.1 cs.2 x h
    have := opM_samples hO s
    simp only [step]
    refine this.trans ?_
    by_cases hs : cs.1.rep x.series = s <;> simp [recvd1, hs]
  | tick t =>
    have := opM_samples (fireStaleness_m cs.1 { cs.2 with now := max cs.2.now t } h).2 s
    simpa [step, tick, recvd1] using this
  | flush =>
    have := opM_samples (flush_m cs.1 cs.2 h) s
    simpa [step, recvd1] using this
  | retire k =>
    have := opM_samples (retire_m cs.1 cs.2 k h) s
    simpa [step, recvd1] using this

theorem runEvents_m : ∀ (evs : List (Event V)) (cs : Config V × State V), Inv cs.2 →
    ∀ s, (memb s (runEvents cs evs).2 ++ tmem (runEvents cs evs).1.2.table s).map (·.sample) ~
      (tmem cs.2.table s).map (·.sample) ++ recvd cs.1 s evs
  | [], cs, _, s => by simp [runEvents, recvd]
  | e :: rest, cs, h, s => by
    have a := step_m cs e h s
    have b := runEvents_m rest (step cs e).1 (step_ok cs e h).1 s
    rw [step_fst] at b
    simp only [runEvents, memb_append, List.map_append, List.append_assoc] at a b ⊢
    simp only [recvd]
    calc (memb s (step cs e).2).map (·.sample) ++
          ((memb s (runEvents (step cs e).1 rest).2).map (·.sample) ++
            (tmem (runEvents (step cs e).1 rest).1.2.table s).map (·.sample))
        ~ (memb s (step cs e).2).map (·.sample) ++
            ((tmem (step cs e).1.2.table s).map (·.sample) ++ recvd (cs.1.next e) s rest) :=
          b.append_left _
      _ = ((memb s (step cs e).2).map (·.sample) ++
            (tmem (step cs e).1.2.table s).map (·.sample)) ++ recvd (cs.1.next e) s rest := by
          simp
      _ ~ ((tmem cs.2.table s).map (·.sample) ++ recvd1 cs.1 s e) ++ recvd (cs.1.next e) s rest :=
          a.append_right _
      _ = (tmem cs.2.table s).map (·.sample) ++
            (recvd1 cs.1 s e ++ recvd (cs.1.next e) s rest) := by simp

/-- **Open property 2, closed (multiset form).** Over any event stream from the initial state,
for every series `s`, the samples carried by the members of the emitted records of `s`, plus the
members still pending or held for `s`, are a permutation of the samples of `s` received. Since
revision 7 this is per effective series: a sample is received for the representative of its id
in the table in force, keyed by it (`recvd`); without clusters both are the sample as received. -/
theorem member_conservation (b : Bool) (cfg : Config V) (evs : List (Event V)) (s : UInt64) :
    let r := runEvents (cfg, State.init b) evs
    (memb s r.2 ++ tmem r.1.2.table s).map (·.sample) ~ recvd cfg s evs := by
  have := runEvents_m evs (cfg, State.init b) (init_inv b) s
  simpa [tmem, State.init] using this

theorem tmem_nil_of_pend (st : State V) (h : Inv st) (s : UInt64) (hp : st.pend s = 0) :
    tmem st.table s = [] := by
  unfold tmem
  split
  · rfl
  · rename_i ss hss
    obtain ⟨h1, h2, -, -⟩ := h s ss hss
    simp only [State.pend, tpend, hss, SeriesState.pend] at hp
    have hh : ss.heldMembers = [] := List.eq_nil_of_length_eq_zero (by omega)
    simp only [SeriesState.pmem, hh, List.append_nil]
    revert h1 hp
    cases ss.pending with
    | none => intro _ _; rfl
    | run x =>
      intro h1 hp
      obtain ⟨-, hc, hne, -⟩ := h1
      simp only [Pending.count] at hp
      exact absurd (List.eq_nil_of_length_eq_zero (by omega)) hne
    | summary x =>
      intro h1 hp
      obtain ⟨-, hc, hne, -⟩ := h1
      simp only [Pending.count] at hp
      exact absurd (List.eq_nil_of_length_eq_zero (by omega)) hne

/-- After a final `flush()`, the members of the emitted records of each series are exactly (as a
multiset) the samples of that series received: every sample reaches exactly one emitted record,
unchanged. -/
theorem members_after_flush (b : Bool) (cfg : Config V) (evs : List (Event V)) (s : UInt64) :
    (memb s (runEvents (cfg, State.init b) (evs ++ [.flush])).2).map (·.sample) ~
      recvd cfg s evs := by
  have hc := member_conservation b cfg (evs ++ [.flush]) s
  simp only at hc
  have hinv := (runEvents_ok evs (cfg, State.init b) (init_inv b)).1
  have hz : tmem (runEvents (cfg, State.init b) (evs ++ [.flush])).1.2.table s = [] := by
    rw [runEvents_append]
    simp only [runEvents, step, List.append_nil]
    exact tmem_nil_of_pend _ (flush_ok _ _ hinv).1.1 s ((flush_ok _ _ hinv).2 s)
  rw [hz, List.append_nil, recvd_append_flush] at hc
  exact hc

end Plausibility
