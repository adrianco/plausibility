import PlausibilitySpec.Model
/-!
# Definitions shared by the proofs

* `acct s rs`: the accounting measure of section 4, the sum over the `Sample`, `Run` and
  `Summary` records of series `s` in `rs` of `1 + suppressed`.
* `pend`: what a series still holds — the `count` of its pending run or summary plus
  `held_suppressed`.
* `RecOK`: the properties of an emitted run or summary that section 10 (5) and (6) require.
* `PendOK`: the invariant of a pending run or summary.
-/
set_option linter.unusedSectionVars false

namespace Plausibility

variable {V : Type} [ValueOps V]
open ValueOps

/-- `1 + suppressed` for records that stand for samples, `0` for `Missing`. -/
def Record.weight (r : Record V) : Nat :=
  match r.body with
  | .missing _ _ => 0
  | _ => 1 + r.verdict.suppressed

def acct (s : UInt64) (rs : List (Record V)) : Nat :=
  (rs.map fun r => if r.series = s then r.weight else 0).sum

def Pending.count : Pending V → Nat
  | .none => 0
  | .run r => r.count
  | .summary x => x.count

def SeriesState.pend (ss : SeriesState V) : Nat := ss.pending.count + ss.heldSuppressed

def tpend (t : Std.HashMap UInt64 (SeriesState V)) (s : UInt64) : Nat :=
  match t[s]? with
  | none => 0
  | some ss => ss.pend

def State.pend (st : State V) (s : UInt64) : Nat := tpend st.table s

/-- Samples received for series `s` in an event list, by the id they carry. -/
def receivedRaw (s : UInt64) : List (Event V) → Nat
  | [] => 0
  | .sample x :: rest => (if x.series = s then 1 else 0) + receivedRaw s rest
  | _ :: rest => receivedRaw s rest

/-- One event's contribution to `received`: a sample counts for its effective series (revision 7,
section 2.2b), the representative of its id in the table `c` in force when it arrives. -/
def received1 (c : Config V) (s : UInt64) : Event V → Nat
  | .sample x => if c.rep x.series = s then 1 else 0
  | _ => 0

/-- Samples received for effective series `s` in an event list, starting with table `c` in force
and following the tables the stream installs (`Config.next`). Without clusters this is
`receivedRaw` (`received_eq_raw`). -/
def received (c : Config V) (s : UInt64) : List (Event V) → Nat
  | [] => 0
  | e :: rest => received1 c s e + received (c.next e) s rest

/-- The values of the members in arrival order (members are stored newest first). -/
def memberValues (ms : List (Member V)) : List V := ms.reverse.map (·.sample.value)

/-- Section 10 (6): the left fold of `+` over the non-NaN values in arrival order. -/
def foldSum (vs : List V) : V :=
  (vs.filter (fun v => !isNaN v)).foldl (fun acc v => add acc v) zero

/-- The samples a record accounts for (ghost): itself and the dropped samples it reports for
a `Sample`; the folded samples for a `Run` (including a held run) or `Summary`; none for
`Missing`. -/
def Record.members : Record V → List (Member V)
  | ⟨.sample _ ms, _⟩ => ms
  | ⟨.run x, _⟩ => x.members
  | ⟨.summary x, _⟩ => x.members
  | ⟨.missing _ _, _⟩ => []

/-- Properties of an emitted record (section 10 (5), (6)): it stands for exactly its members
(`1 + suppressed` is their number), every flag of every member is in its verdict, every run
and summary is `SUMMARISED` with a `count` that fits a `u32` (so `suppressed` never saturates),
and a summary's `count` and `sum` are exact. -/
def RecOK (r : Record V) : Prop :=
  r.weight = r.members.length ∧
  (∀ m ∈ r.members, Flags.subset m.flags r.verdict.flags) ∧
  match r.body with
  | .run x => hasFlag r.verdict.flags Flag.SUMMARISED ∧ x.count ≤ U32_MAX
  | .summary x =>
    hasFlag r.verdict.flags Flag.SUMMARISED ∧
    x.count = x.members.length ∧ x.sum = foldSum (memberValues x.members) ∧
    x.count ≤ U32_MAX
  | _ => True

def RunOK (k : UInt64) (x : Run V) : Prop :=
  x.series = k ∧ x.count = x.members.length ∧ x.members ≠ [] ∧ x.count ≤ U32_MAX ∧
  hasFlag x.flags Flag.SUMMARISED ∧ ∀ m ∈ x.members, Flags.subset m.flags x.flags

def SumOK (k : UInt64) (x : Summary V) : Prop :=
  x.series = k ∧ x.count = x.members.length ∧ x.members ≠ [] ∧ x.count ≤ U32_MAX ∧
  hasFlag x.flags Flag.SUMMARISED ∧ (∀ m ∈ x.members, Flags.subset m.flags x.flags) ∧
  x.sum = foldSum (memberValues x.members)

def PendOK (k : UInt64) : Pending V → Prop
  | .none => True
  | .run x => RunOK k x
  | .summary x => SumOK k x

/-- The per-series invariant: the pending record is well formed, and the held samples are
exactly `held_suppressed` many with their flags in `held_flags`, and `held_suppressed` fits
in a `u32` without saturating. -/
def SeriesOK (k : UInt64) (ss : SeriesState V) : Prop :=
  PendOK k ss.pending ∧ ss.heldMembers.length = ss.heldSuppressed ∧
  (∀ m ∈ ss.heldMembers, Flags.subset m.flags ss.heldFlags) ∧ ss.heldSuppressed ≤ U32_MAX

/-- Every record in `out` belongs to series `k` and satisfies `RecOK`. -/
def OutOK (k : UInt64) (out : List (Record V)) : Prop :=
  ∀ r ∈ out, r.series = k ∧ RecOK r

/-- Every record in `out` satisfies `RecOK`. -/
def AllOK (out : List (Record V)) : Prop := ∀ r ∈ out, RecOK r

/-- The state invariant: every pending record is well formed for its key. -/
def Inv (st : State V) : Prop := ∀ s ss, st.table[s]? = some ss → SeriesOK s ss

/-! ## Flag bit lemmas (bitwise, by `UInt16 → BitVec` extensionality; kernel-checked) -/

theorem flags_ext {a b : Flags} (h : ∀ i, i < 16 → a.toBitVec.getLsbD i = b.toBitVec.getLsbD i) :
    a = b := by
  apply UInt16.toBitVec_inj.mp
  ext i hi
  have := h i hi
  rwa [BitVec.getLsbD_eq_getElem hi, BitVec.getLsbD_eq_getElem hi] at this

theorem flags_bit {a b : Flags} (h : a = b) (i : Nat) :
    a.toBitVec.getLsbD i = b.toBitVec.getLsbD i := by rw [h]

theorem subset_or_left (a b : Flags) : Flags.subset a (a ||| b) := by
  unfold Flags.subset
  apply flags_ext; intro i _
  simp only [UInt16.toBitVec_and, UInt16.toBitVec_or, BitVec.getLsbD_and, BitVec.getLsbD_or]
  cases a.toBitVec.getLsbD i <;> simp

theorem subset_or_right (a b : Flags) : Flags.subset b (a ||| b) := by
  unfold Flags.subset
  apply flags_ext; intro i _
  simp only [UInt16.toBitVec_and, UInt16.toBitVec_or, BitVec.getLsbD_and, BitVec.getLsbD_or]
  cases b.toBitVec.getLsbD i <;> simp

theorem subset_or_of_subset {a b : Flags} (c : Flags) (h : Flags.subset a b) :
    Flags.subset a (b ||| c) := by
  unfold Flags.subset at *
  apply flags_ext; intro i _
  have hi := flags_bit h i
  simp only [UInt16.toBitVec_and, UInt16.toBitVec_or, BitVec.getLsbD_and,
    BitVec.getLsbD_or] at hi ⊢
  cases ha : a.toBitVec.getLsbD i <;> simp_all

theorem hasFlag_or_of_left {a : Flags} (b f : Flags) (h : hasFlag a f = true) :
    hasFlag (a ||| b) f = true := by
  unfold hasFlag at *
  simp only [bne_iff_ne, ne_eq] at *
  intro hz; apply h
  apply flags_ext; intro i _
  have hi := flags_bit hz i
  simp only [UInt16.toBitVec_and, UInt16.toBitVec_or, BitVec.getLsbD_and, BitVec.getLsbD_or,
    UInt16.toBitVec_zero, BitVec.getLsbD_zero] at hi ⊢
  cases ha : a.toBitVec.getLsbD i <;> simp_all

theorem hasFlag_or_self_right (a f : Flags) (h : hasFlag f f = true) :
    hasFlag (a ||| f) f = true := by
  unfold hasFlag at *
  simp only [bne_iff_ne, ne_eq] at *
  intro hz; apply h
  apply flags_ext; intro i _
  have hi := flags_bit hz i
  simp only [UInt16.toBitVec_and, UInt16.toBitVec_or, BitVec.getLsbD_and, BitVec.getLsbD_or,
    UInt16.toBitVec_zero, BitVec.getLsbD_zero] at hi ⊢
  cases ha : f.toBitVec.getLsbD i <;> simp_all

theorem hasFlag_or_self_left (a f : Flags) (h : hasFlag f f = true) :
    hasFlag (f ||| a) f = true := by
  have := hasFlag_or_self_right a f h
  unfold hasFlag at *
  rwa [show f ||| a = a ||| f from by
    apply flags_ext; intro i _
    simp only [UInt16.toBitVec_or, BitVec.getLsbD_or, Bool.or_comm]]

theorem summarised_self : hasFlag Flag.SUMMARISED Flag.SUMMARISED = true := by decide

theorem subset_refl (a : Flags) : Flags.subset a a := by
  unfold Flags.subset
  apply flags_ext; intro i _
  simp only [UInt16.toBitVec_and, BitVec.getLsbD_and, Bool.and_self]

theorem subset_trans {a b c : Flags} (h1 : Flags.subset a b) (h2 : Flags.subset b c) :
    Flags.subset a c := by
  unfold Flags.subset at *
  apply flags_ext; intro i _
  have g1 := flags_bit h1 i
  have g2 := flags_bit h2 i
  simp only [UInt16.toBitVec_and, BitVec.getLsbD_and] at g1 g2 ⊢
  cases ha : a.toBitVec.getLsbD i <;> cases hb : b.toBitVec.getLsbD i <;> simp_all

theorem subset_hasFlag {a b : Flags} (f : Flags) (h : Flags.subset a b)
    (ha : hasFlag a f = true) : hasFlag b f = true := by
  unfold Flags.subset at h
  rw [← h] at ha
  unfold hasFlag at *
  simp only [bne_iff_ne, ne_eq] at *
  intro hz; apply ha
  apply flags_ext; intro i _
  have hi := flags_bit hz i
  simp only [UInt16.toBitVec_and, BitVec.getLsbD_and, UInt16.toBitVec_zero,
    BitVec.getLsbD_zero] at hi ⊢
  cases a.toBitVec.getLsbD i <;> simp_all

/-! ## `acct` lemmas -/

@[simp] theorem acct_nil (s : UInt64) : acct s ([] : List (Record V)) = 0 := rfl

@[simp] theorem acct_append (s : UInt64) (a b : List (Record V)) :
    acct s (a ++ b) = acct s a + acct s b := by
  simp [acct, List.map_append, List.sum_append]

@[simp] theorem acct_cons (s : UInt64) (r : Record V) (rs : List (Record V)) :
    acct s (r :: rs) = (if r.series = s then r.weight else 0) + acct s rs := by
  simp [acct]

theorem acct_of_series_ne {s k : UInt64} {out : List (Record V)}
    (h : ∀ r ∈ out, r.series = k) (hne : k ≠ s) : acct s out = 0 := by
  induction out with
  | nil => rfl
  | cons r rs ih =>
    rw [acct_cons, ih (fun r' hr' => h r' (List.mem_cons_of_mem _ hr'))]
    have := h r List.mem_cons_self
    simp [this, hne]

theorem OutOK.append {k : UInt64} {a b : List (Record V)} (ha : OutOK k a) (hb : OutOK k b) :
    OutOK k (a ++ b) := by
  intro r hr; rcases List.mem_append.mp hr with h | h
  · exact ha r h
  · exact hb r h

theorem OutOK.nil (k : UInt64) : OutOK k ([] : List (Record V)) := by
  intro r hr; cases hr

theorem AllOK.append {a b : List (Record V)} (ha : AllOK a) (hb : AllOK b) : AllOK (a ++ b) := by
  intro r hr; rcases List.mem_append.mp hr with h | h
  · exact ha r h
  · exact hb r h

theorem OutOK.allOK {k : UInt64} {out : List (Record V)} (h : OutOK k out) : AllOK out :=
  fun r hr => (h r hr).2

/-! ## Table lemmas -/

theorem getElem?_insert_eq (t : Std.HashMap UInt64 (SeriesState V)) (k s : UInt64)
    (v : SeriesState V) : (t.insert k v)[s]? = if k = s then some v else t[s]? := by
  rw [Std.HashMap.getElem?_insert]; simp [beq_iff_eq]

theorem tpend_insert (t : Std.HashMap UInt64 (SeriesState V)) (k s : UInt64)
    (v : SeriesState V) : tpend (t.insert k v) s = if k = s then v.pend else tpend t s := by
  unfold tpend; rw [getElem?_insert_eq]; by_cases h : k = s <;> simp [h]

end Plausibility
