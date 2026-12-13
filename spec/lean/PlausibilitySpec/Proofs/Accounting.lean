import PlausibilitySpec.Proofs.Series
/-!
# Section 10 (1) accounting and (2) fail-open, for the whole state machine

Also carries `AllOK` (every emitted run and summary satisfies `RecOK`) through every operation,
from which `Hazards.lean` derives properties (5) and (6).
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

def TInv (t : Std.HashMap UInt64 (SeriesState V)) : Prop :=
  ∀ s x, t[s]? = some x → SeriesOK s x

theorem inv_iff (st : State V) : Inv st ↔ TInv st.table := Iff.rfl

/-- Replacing the state of series `k`: invariant and conservation for every series. -/
theorem update_lemma {t : Std.HashMap UInt64 (SeriesState V)} {k : UInt64}
    {ss ss' : SeriesState V} {out : List (Record V)} {d : Nat}
    (hinv : TInv t) (hold : tpend t k = ss.pend) (hout : OutOK k out)
    (hcons : acct k out + ss'.pend = ss.pend + d) (hok : SeriesOK k ss') :
    TInv (t.insert k ss') ∧
      ∀ s, acct s out + tpend (t.insert k ss') s = tpend t s + (if k = s then d else 0) := by
  refine ⟨?_, ?_⟩
  · intro s x hx
    rw [getElem?_insert_eq] at hx
    by_cases hk : k = s
    · subst hk; simp at hx; subst hx; exact hok
    · simp [hk] at hx; exact hinv s x hx
  · intro s
    rw [tpend_insert]
    by_cases hk : k = s
    · subst hk; simp; omega
    · simp [hk, acct_of_series_ne (fun r hr => (hout r hr).1) hk]

/-- `update_lemma` from a per-series stage. -/
theorem update_stage {t : Std.HashMap UInt64 (SeriesState V)} {k : UInt64}
    {ss : SeriesState V} {r : SeriesState V × List (Record V)} {d : Nat}
    (hinv : TInv t) (hold : tpend t k = ss.pend) (hs : StageOK k ss r d) :
    TInv (t.insert k r.1) ∧
      ∀ s, acct s r.2 + tpend (t.insert k r.1) s = tpend t s + (if k = s then d else 0) :=
  update_lemma hinv hold hs.1 hs.2.1 hs.2.2

/-- The shape of a whole-state operation: invariant kept, emitted records OK, and per-series
conservation `acct s out + pend' s = pend s + d s`. -/
theorem allOK_nil : AllOK ([] : List (Record V)) := fun _ hr => by cases hr

def OpOK (st : State V) (r : State V × List (Record V)) (d : UInt64 → Nat) : Prop :=
  Inv r.1 ∧ AllOK r.2 ∧ ∀ s, acct s r.2 + r.1.pend s = st.pend s + d s

theorem forEachSeries_ok (f : State V → UInt64 → State V × List (Record V))
    (hf : ∀ st s, Inv st → OpOK st (f st s) (fun _ => 0)) :
    ∀ (l : List UInt64) (st : State V), Inv st →
      OpOK st (forEachSeries f st l) (fun _ => 0)
  | [], st, h => ⟨h, allOK_nil, fun s => by simp [forEachSeries]⟩
  | s :: rest, st, h => by
    obtain ⟨h1, h2, h3⟩ := hf st s h
    obtain ⟨g1, g2, g3⟩ := forEachSeries_ok f hf rest (f st s).1 h1
    refine ⟨g1, AllOK.append h2 g2, fun s' => ?_⟩
    simp only [forEachSeries, acct_append]
    have := h3 s'; have := g3 s'; simp at *; omega

/-! ## Staleness -/

theorem fireOne_ok (cfg : Config V) (st : State V) (k : UInt64) (h : Inv st) :
    OpOK st (fireOne cfg st k) (fun _ => 0) := by
  unfold fireOne
  split
  · exact ⟨h, allOK_nil, fun s => by simp⟩
  · rename_i ss hss
    dsimp only
    split
    · have hp := h k ss hss
      have s1 := (flushPending_stage cfg st.now ss hp).comp
        (emitHeld_stage cfg st.now (flushPending cfg st.now ss).1
          (flushPending_stage cfg st.now ss hp).2.2)
      generalize (emitHeld cfg st.now k (flushPending cfg st.now ss).1) = r2 at s1 ⊢
      generalize flushPending cfg st.now ss = r1 at s1 ⊢
      have s2 : StageOK k r2.1 ({ r2.1 with missingReported := true },
          [missingRecord cfg st.now k ss.deadlineNs r2.1.rung]) 0 := by
        refine ⟨?_, ?_, s1.2.2⟩
        · intro r hr; simp only [List.mem_singleton] at hr; subst hr
          exact ⟨rfl, by simp [RecOK, missingRecord, Record.weight, Record.members]⟩
        · simp [missingRecord, Record.series, Record.weight, SeriesState.pend]
      have s3 := s1.comp s2
      have hold : tpend st.table k = ss.pend := by simp [tpend, hss]
      obtain ⟨u1, u2⟩ := update_stage h hold s3
      refine ⟨u1, s3.1.allOK, fun s => ?_⟩
      have := u2 s; simp only [State.pend] at *; simpa [List.append_assoc] using this
    · exact ⟨h, allOK_nil, fun s => by simp⟩

theorem fireStaleness_ok (cfg : Config V) (st : State V) (h : Inv st) :
    OpOK st (fireStaleness cfg st) (fun _ => 0) := by
  unfold fireStaleness
  split
  · exact forEachSeries_ok _ (fun st s h => fireOne_ok cfg st s h) _ _ h
  · split
    · split
      · exact forEachSeries_ok _ (fun st s h => fireOne_ok cfg st s h) _ _ h
      · exact ⟨h, allOK_nil, fun s => by simp⟩
    · exact ⟨h, allOK_nil, fun s => by simp⟩

/-! ## observe -/

theorem rollGlobal_table (cfg : Config V) (st : State V) :
    (rollGlobal cfg st).table = st.table := by
  unfold rollGlobal; dsimp only; split <;> rfl

theorem observeSeries_ok (cfg : Config V) (st : State V) (smp : Sample V) (ss : SeriesState V)
    (h : Inv st) (hold : tpend st.table smp.series = ss.pend) (hp : SeriesOK smp.series ss) :
    OpOK st (observeSeries cfg st smp ss) (fun s => if smp.series = s then 1 else 0) := by
  unfold observeSeries
  dsimp only
  obtain ⟨p1, p2, p3⟩ := processSeries_stage cfg (cfg.resolve smp.series smp.cls) (rollGlobal cfg st).now
    (rollGlobal cfg st).globalWindowCount smp ss hp
  have h' : TInv (rollGlobal cfg st).table := by rw [rollGlobal_table]; exact h
  have hold' : tpend (rollGlobal cfg st).table smp.series = ss.pend := by
    rw [rollGlobal_table]; exact hold
  obtain ⟨u1, u2⟩ := update_lemma h' hold' p1 p2 p3
  refine ⟨u1, p1.allOK, fun s => ?_⟩
  have := u2 s
  simp only [State.pend, rollGlobal_table] at *
  exact this

/-- Section 5 steps 2 to 5 for a keyed sample: checked, or passed `UNCHECKED` at the
cardinality cap, it adds exactly one to the accounting of `smp.series` and none to others. -/
theorem observeRest_ok (cfg : Config V) (smp : Sample V) (st : State V) (h : Inv st) :
    OpOK st (observeRest cfg smp st) (fun s => if smp.series = s then 1 else 0) := by
  unfold observeRest
  split
  · rename_i hnone
    split
    · refine ⟨h, fun x hx => by
        simp only [List.mem_singleton] at hx; subst hx
        refine ⟨by simp [Record.weight, Record.members, uncheckedRecord, mkVerdict], ?_, trivial⟩
        intro m hm
        simp only [Record.members, uncheckedRecord, List.mem_singleton] at hm
        subst hm; exact subset_refl _, ?_⟩
      intro s
      simp only [State.pend]
      by_cases hs : smp.series = s
      · subst hs; simp [uncheckedRecord, Record.series, Record.weight, mkVerdict, acct, tpend,
          hnone]
      · simp [uncheckedRecord, Record.series, hs, acct]
    · have hold : tpend st.table smp.series =
          (initSeries (cfg.resolve smp.series smp.cls) st.now).pend := by
        simp [tpend, hnone, initSeries, SeriesState.pend, Pending.count]
      exact observeSeries_ok cfg st smp _ h hold
        ⟨trivial, rfl, fun m hm => (by simp [initSeries] at hm), Nat.zero_le _⟩
  · rename_i ss hss
    have hold : tpend st.table smp.series = ss.pend := by simp [tpend, hss]
    exact observeSeries_ok cfg st smp ss h hold (h _ _ hss)

theorem tick_ok (cfg : Config V) (st : State V) (t : Int64) (h : Inv st) :
    OpOK st (tick cfg st t) (fun _ => 0) :=
  fireStaleness_ok cfg { st with now := max st.now t } h

/-! ## flush -/

theorem flushSeries_ok (cfg : Config V) (st : State V) (k : UInt64) (h : Inv st) :
    OpOK st (flushSeries cfg st k) (fun _ => 0) := by
  unfold flushSeries
  split
  · exact ⟨h, allOK_nil, fun s => by simp⟩
  · rename_i ss hss
    dsimp only
    have hp := h k ss hss
    have s1 := (flushPending_stage cfg st.now ss hp).comp
      (emitHeld_stage cfg st.now (flushPending cfg st.now ss).1
        (flushPending_stage cfg st.now ss hp).2.2)
    have hold : tpend st.table k = ss.pend := by simp [tpend, hss]
    obtain ⟨u1, u2⟩ := update_stage h hold s1
    refine ⟨u1, s1.1.allOK, fun s => ?_⟩
    have := u2 s; simp only [State.pend] at *; simpa using this

theorem emitHeld_zero (cfg : Config V) (now : Int64) (k : UInt64) (ss : SeriesState V) :
    (emitHeld cfg now k ss).1.heldSuppressed = 0 ∧
      (emitHeld cfg now k ss).1.pending = ss.pending := by
  unfold emitHeld; split
  · simp
  · rename_i hz; simp at hz ⊢; omega

theorem flushSeries_zero (cfg : Config V) (st : State V) (k : UInt64) :
    (flushSeries cfg st k).1.pend k = 0 ∧
      ∀ s, k ≠ s → (flushSeries cfg st k).1.pend s = st.pend s := by
  unfold flushSeries
  split
  · rename_i hnone
    exact ⟨by simp [State.pend, tpend, hnone], fun _ _ => rfl⟩
  · rename_i ss _
    dsimp only
    refine ⟨?_, fun s hks => ?_⟩
    · obtain ⟨z1, z2⟩ := emitHeld_zero cfg st.now k (flushPending cfg st.now ss).1
      rw [flushPending_fst] at z1 z2
      simp [State.pend, tpend_insert, SeriesState.pend, z1, z2, flushPending_fst, Pending.count]
    · simp [State.pend, tpend_insert, hks]

theorem forEachSeries_flush_zero (cfg : Config V) :
    ∀ (l : List UInt64) (st : State V) (s : UInt64), (s ∈ l ∨ st.pend s = 0) →
      (forEachSeries (flushSeries cfg) st l).1.pend s = 0
  | [], st, s, h => by simpa [forEachSeries] using h
  | k :: rest, st, s, h => by
    simp only [forEachSeries]
    apply forEachSeries_flush_zero cfg rest
    obtain ⟨z1, z2⟩ := flushSeries_zero cfg st k
    by_cases hks : k = s
    · subst hks; exact Or.inr z1
    · rcases h with h | h
      · simp [Ne.symm hks] at h; exact Or.inl h
      · exact Or.inr (by rw [z2 s hks, h])

theorem pend_of_not_mem_keys (st : State V) (s : UInt64) (h : s ∉ st.table.keys) :
    st.pend s = 0 := by
  have : st.table[s]? = none := by
    rw [Std.HashMap.getElem?_eq_none]
    intro hm; exact h (Std.HashMap.mem_keys.mpr hm)
  simp [State.pend, tpend, this]

/-- `flush()` empties every series' pending state, and its records account for exactly what
was pending. -/
theorem getElem?_erase_eq (t : Std.HashMap UInt64 (SeriesState V)) (k s : UInt64) :
    (t.erase k)[s]? = if k = s then none else t[s]? := by
  rw [Std.HashMap.getElem?_erase]; simp [beq_iff_eq]

/-- Revision 6 `retire`: the series' pending record and held run are emitted and its state is
deleted; accounting is conserved for every series (the retired one's pending count moves into
the emitted records) and the invariant is kept. -/
theorem retire_ok (cfg : Config V) (st : State V) (k : UInt64) (h : Inv st) :
    OpOK st (retire cfg st k) (fun _ => 0) ∧ (retire cfg st k).1.pend k = 0 := by
  unfold retire
  split
  · rename_i hnone
    exact ⟨⟨h, allOK_nil, fun s => by simp⟩, by simp [State.pend, tpend, hnone]⟩
  · rename_i ss hss
    dsimp only
    have hp := h k ss hss
    have s1 := (flushPending_stage cfg st.now ss hp).comp
      (emitHeld_stage cfg st.now (flushPending cfg st.now ss).1
        (flushPending_stage cfg st.now ss hp).2.2)
    obtain ⟨z1, z2⟩ := emitHeld_zero cfg st.now k (flushPending cfg st.now ss).1
    rw [flushPending_fst] at z1 z2
    have hz : (emitHeld cfg st.now k (flushPending cfg st.now ss).1).1.pend = 0 := by
      rw [flushPending_fst]; simp [SeriesState.pend, z1, z2, Pending.count]
    obtain ⟨o1, o2, _⟩ := s1
    simp only [hz, Nat.add_zero] at o2
    refine ⟨⟨?_, o1.allOK, fun s => ?_⟩, ?_⟩
    · intro s x hx
      simp only [getElem?_erase_eq] at hx
      split at hx
      · cases hx
      · exact h s x hx
    · simp only [State.pend, tpend, getElem?_erase_eq]
      by_cases hk : k = s
      · subst hk; simp [hss]; simpa [tpend, hss] using o2
      · simp [hk, acct_of_series_ne (fun r hr => (o1 r hr).1) hk]
    · simp [State.pend, tpend]

/-- Revision 7: the lazy retire of a cluster member's own state conserves accounting. -/
theorem clusterRetire_ok (cfg : Config V) (st : State V) (smp : Sample V) (h : Inv st) :
    OpOK st (clusterRetire cfg st smp) (fun _ => 0) := by
  unfold clusterRetire
  split
  · exact ⟨h, allOK_nil, fun s => by simp⟩
  · exact (retire_ok cfg st smp.series h).1

/-- Section 10 (2), fail-open: every `observe` (checked, or passed `UNCHECKED` at the
cardinality cap) increases the accounting (`acct` of the records emitted plus what the series
holds pending) of the sample's effective series, the representative of its id in the table in
force (revision 7), by exactly one, and changes no other series' accounting. Without clusters
the effective series is the sample's own (`rep_of_unmapped`). -/
theorem observe_ok (cfg : Config V) (st : State V) (smp : Sample V) (h : Inv st) :
    OpOK st (observe cfg st smp) (fun s => if cfg.rep smp.series = s then 1 else 0) := by
  unfold observe
  dsimp only
  have h0 : Inv { st with now := max st.now smp.arrivalNs } := h
  obtain ⟨f1, f2, f3⟩ := fireStaleness_ok cfg { st with now := max st.now smp.arrivalNs } h0
  generalize fireStaleness cfg { st with now := max st.now smp.arrivalNs } = r at f1 f2 f3
  have f3' : ∀ s, acct s r.2 + r.1.pend s = st.pend s := f3
  obtain ⟨c1, c2, c3⟩ := clusterRetire_ok cfg r.1 smp f1
  generalize clusterRetire cfg r.1 smp = r1 at c1 c2 c3
  obtain ⟨o1, o2, o3⟩ := observeRest_ok cfg (smp.keyed cfg) r1.1 c1
  generalize observeRest cfg (smp.keyed cfg) r1.1 = r2 at o1 o2 o3
  refine ⟨o1, AllOK.append (AllOK.append f2 c2) o2, fun s => ?_⟩
  have e1 := f3' s
  have e2 := c3 s
  have e3 := o3 s
  have hk : (smp.keyed cfg).series = cfg.rep smp.series := rfl
  rw [hk] at e3
  simp only [acct_append, Nat.add_zero] at e1 e2 e3 ⊢
  omega

theorem flush_ok (cfg : Config V) (st : State V) (h : Inv st) :
    OpOK st (flush cfg st) (fun _ => 0) ∧ ∀ s, (flush cfg st).1.pend s = 0 := by
  refine ⟨forEachSeries_ok _ (fun st s h => flushSeries_ok cfg st s h) _ _ h, fun s => ?_⟩
  unfold flush
  apply forEachSeries_flush_zero
  by_cases hs : s ∈ st.table.keys
  · exact Or.inl ((List.mergeSort_perm _ _).mem_iff.mpr hs)
  · exact Or.inr (pend_of_not_mem_keys st s hs)

/-! ## Event streams -/

theorem step_fst (cs : Config V × State V) (e : Event V) : (step cs e).1.1 = cs.1.next e := by
  cases e with
  | config c =>
    by_cases hc : (c.valid && decide (c.version > cs.1.version)) = true <;>
      simp [step, Config.next, hc]
  | sample x => rfl
  | tick t => rfl
  | flush => rfl
  | retire k => rfl

theorem step_ok (cs : Config V × State V) (e : Event V) (h : Inv cs.2) :
    OpOK cs.2 ((step cs e).1.2, (step cs e).2) (fun s => received1 cs.1 s e) := by
  cases e with
  | config c =>
    simp only [step]
    split
    · exact ⟨h, allOK_nil, fun s => by simp [received1]⟩
    · exact ⟨h, allOK_nil, fun s => by simp [received1, State.pend]⟩
  | sample x =>
    obtain ⟨a, b, c⟩ := observe_ok cs.1 cs.2 x h
    exact ⟨a, b, fun s => by simpa [step, received1] using c s⟩
  | tick t =>
    obtain ⟨a, b, c⟩ := tick_ok cs.1 cs.2 t h
    exact ⟨a, b, fun s => by simpa [step, received1] using c s⟩
  | flush =>
    obtain ⟨⟨a, b, c⟩, _⟩ := flush_ok cs.1 cs.2 h
    exact ⟨a, b, fun s => by simpa [step, received1] using c s⟩
  | retire x =>
    obtain ⟨⟨a, b, c⟩, _⟩ := retire_ok cs.1 cs.2 x h
    exact ⟨a, b, fun s => by simpa [step, received1] using c s⟩

theorem runEvents_ok : ∀ (evs : List (Event V)) (cs : Config V × State V), Inv cs.2 →
    OpOK cs.2 ((runEvents cs evs).1.2, (runEvents cs evs).2) (fun s => received cs.1 s evs)
  | [], cs, h => ⟨h, allOK_nil, fun s => by simp [runEvents, received]⟩
  | e :: rest, cs, h => by
    obtain ⟨a1, a2, a3⟩ := step_ok cs e h
    obtain ⟨b1, b2, b3⟩ := runEvents_ok rest (step cs e).1 a1
    refine ⟨b1, AllOK.append a2 b2, fun s => ?_⟩
    rw [step_fst] at b3
    have := a3 s; have := b3 s
    simp only [runEvents, acct_append, received] at *
    omega

theorem init_inv (b : Bool) : Inv (State.init b : State V) := by
  intro s ss hs; simp [State.init] at hs

theorem init_pend (b : Bool) (s : UInt64) : (State.init b : State V).pend s = 0 := by
  simp [State.pend, tpend, State.init]

theorem runEvents_append : ∀ (a b : List (Event V)) (cs : Config V × State V),
    runEvents cs (a ++ b) =
      ((runEvents (runEvents cs a).1 b).1, (runEvents cs a).2 ++ (runEvents (runEvents cs a).1 b).2)
  | [], b, cs => by simp [runEvents]
  | e :: rest, b, cs => by
    simp only [List.cons_append, runEvents]
    rw [runEvents_append rest b]
    simp

/-! ## Main theorems -/

/-- **Section 10 (1), accounting invariant.** From the initial state, over any event stream
(including threshold-table changes), for every series: the sum over its emitted `Sample`,
`Run` and `Summary` records of `1 + suppressed`, plus what it still holds (pending run or
summary count and `held_suppressed`), equals the samples received for it. Since revision 7 a
sample is received for its effective series: the representative of its id in the table in force
when it arrives (`received`). Without clusters that is its own id (`accounting_raw`). -/
theorem accounting (b : Bool) (cfg : Config V) (evs : List (Event V)) (s : UInt64) :
    let r := runEvents (cfg, State.init b) evs
    acct s r.2 + r.1.2.pend s = received cfg s evs := by
  obtain ⟨_, _, h⟩ := runEvents_ok evs (cfg, State.init b) (init_inv b)
  have := h s
  simp only [init_pend] at this
  simpa using this

/-- **Section 10 (1), after flush.** Once all pending runs and summaries are flushed, the
emitted records alone account for every sample received. -/
theorem accounting_after_flush (b : Bool) (cfg : Config V) (evs : List (Event V)) (s : UInt64) :
    acct s (runEvents (cfg, State.init b) (evs ++ [.flush])).2 = received cfg s evs := by
  rw [runEvents_append]
  have h1 := accounting b cfg evs s
  obtain ⟨hinv, _, _⟩ := runEvents_ok evs (cfg, State.init b) (init_inv b)
  generalize runEvents (cfg, State.init b) evs = r at h1 hinv
  obtain ⟨⟨_, _, c⟩, z⟩ := flush_ok r.1.1 r.1.2 hinv
  have := c s
  have hz := z s
  simp only [runEvents, step, acct_append, List.append_nil] at *
  omega

/-- **Section 10 (2), fail-open**, at the level of whole streams: each sample event adds
exactly one to its effective series' accounting (revision 7) and none to any other series. -/
theorem fail_open (cfg : Config V) (st : State V) (smp : Sample V) (h : Inv st) (s : UInt64) :
    acct s (observe cfg st smp).2 + (observe cfg st smp).1.pend s =
      st.pend s + (if cfg.rep smp.series = s then 1 else 0) :=
  (observe_ok cfg st smp h).2.2 s

/-! ## Revision 7: without clusters, effective ids are the ids received -/

/-- A table that maps no series to a cluster: every series is its own representative. -/
def NoClusters (c : Config V) : Prop := ∀ s, c.rep s = s

theorem rep_of_unmapped (c : Config V) (s : UInt64) (h : c.clusters[s]? = none) :
    c.rep s = s := by
  simp [Config.rep, h]

theorem noClusters_of_unmapped (c : Config V) (h : ∀ s : UInt64, c.clusters[s]? = none) : NoClusters c :=
  fun s => rep_of_unmapped c s (h s)

theorem keyed_of_noClusters (c : Config V) (h : NoClusters c) (smp : Sample V) :
    smp.keyed c = smp := by
  simp [Sample.keyed, h smp.series]

theorem received_eq_raw (c : Config V) (s : UInt64) : ∀ (evs : List (Event V)),
    NoClusters c → (∀ c', Event.config c' ∈ evs → NoClusters c') →
      received c s evs = receivedRaw s evs
  | [], _, _ => rfl
  | e :: rest, hc, he => by
    have he' : ∀ c', Event.config c' ∈ rest → NoClusters c' :=
      fun c' h => he c' (List.mem_cons_of_mem _ h)
    cases e with
    | config c' =>
      have hn : NoClusters (c.next (.config c')) := by
        simp only [Config.next]; split
        · exact he c' (List.mem_cons_self ..)
        · exact hc
      simp only [received, received1, receivedRaw, Nat.zero_add]
      exact received_eq_raw _ s rest hn he'
    | sample x =>
      simp only [received, received1, receivedRaw, hc x.series, Config.next]
      rw [received_eq_raw _ s rest hc he']
    | tick t =>
      simp only [received, received1, receivedRaw, Config.next, Nat.zero_add]
      exact received_eq_raw _ s rest hc he'
    | flush =>
      simp only [received, received1, receivedRaw, Config.next, Nat.zero_add]
      exact received_eq_raw _ s rest hc he'
    | retire k =>
      simp only [received, received1, receivedRaw, Config.next, Nat.zero_add]
      exact received_eq_raw _ s rest hc he'

/-- **Section 10 (1) without clusters.** When neither the initial table nor any table in the
stream maps a series to a cluster, the accounting invariant holds per series id as received,
exactly as in revision 6. -/
theorem accounting_raw (b : Bool) (cfg : Config V) (evs : List (Event V)) (s : UInt64)
    (hc : NoClusters cfg) (he : ∀ c', Event.config c' ∈ evs → NoClusters c') :
    let r := runEvents (cfg, State.init b) evs
    acct s r.2 + r.1.2.pend s = receivedRaw s evs := by
  rw [← received_eq_raw cfg s evs hc he]
  exact accounting b cfg evs s

end Plausibility

namespace Plausibility
variable {V : Type} [ValueOps V]

/-- Revision 4: `held_suppressed` is a `u32` that never saturates, in every reachable state. -/
theorem held_bounded (b : Bool) (cfg : Config V) (evs : List (Event V)) (s : UInt64)
    (ss : SeriesState V)
    (h : (runEvents (cfg, State.init b) evs).1.2.table[s]? = some ss) :
    ss.heldSuppressed ≤ U32_MAX :=
  ((runEvents_ok evs (cfg, State.init b) (init_inv b)).1 s ss h).2.2.2

end Plausibility
