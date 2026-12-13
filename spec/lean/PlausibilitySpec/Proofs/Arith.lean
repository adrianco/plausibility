import PlausibilitySpec.Arith
/-!
# The native `Int64` saturating operations agree with their reference meaning

`Ref.satAdd a b = clamp(a + b)` on mathematical integers, and likewise for subtraction. These
are used for every deadline, window boundary, lag and EWMA. Multiplication, floor division, the
EWMA and the lag conversion are proved against their references at the end of the file.
-/
namespace Plausibility

private theorem bmod_eq (x : Int) (h1 : -9223372036854775808 ≤ x)
    (h2 : x < 9223372036854775808) : x.bmod 18446744073709551616 = x := by
  unfold Int.bmod; dsimp only; split <;> omega

private theorem toInt_add_of (a b : Int64) (h1 : -9223372036854775808 ≤ a.toInt + b.toInt)
    (h2 : a.toInt + b.toInt < 9223372036854775808) : (a + b).toInt = a.toInt + b.toInt := by
  rw [Int64.toInt_add]; exact bmod_eq _ h1 h2

private theorem toInt_sub_of (a b : Int64) (h1 : -9223372036854775808 ≤ a.toInt - b.toInt)
    (h2 : a.toInt - b.toInt < 9223372036854775808) : (a - b).toInt = a.toInt - b.toInt := by
  rw [Int64.toInt_sub]; exact bmod_eq _ h1 h2

private theorem lt_iff (a b : Int64) : a < b ↔ a.toInt < b.toInt := Int64.lt_iff_toInt_lt

theorem satAdd_toInt (a b : Int64) :
    (satAdd a b).toInt = Ref.satAdd a.toInt b.toInt := by
  have ha1 := Int64.le_toInt a; have ha2 := Int64.toInt_lt a
  have hb1 := Int64.le_toInt b; have hb2 := Int64.toInt_lt b
  have hmax := Int64.toInt_maxValue; have hmin := Int64.toInt_minValue
  have h0 : (0 : Int64).toInt = 0 := rfl
  unfold satAdd Ref.satAdd clampI64 I64_MIN I64_MAX
  by_cases hb : b > 0
  · have hb' := (lt_iff _ _).mp hb
    have e : (Int64.maxValue - b).toInt = Int64.maxValue.toInt - b.toInt :=
      toInt_sub_of _ _ (by omega) (by omega)
    rw [ite_eq_left hb]
    by_cases hc : a > Int64.maxValue - b
    · have hc' := (lt_iff _ _).mp hc
      rw [ite_eq_left hc]; rw [e] at hc'
      have : ¬ (a.toInt + b.toInt < -9223372036854775808) := by omega
      rw [ite_eq_right this, ite_eq_left (by omega)]; omega
    · have hc' : ¬ (Int64.maxValue - b).toInt < a.toInt := fun h => hc ((lt_iff _ _).mpr h)
      rw [ite_eq_right hc]; rw [e] at hc'
      rw [toInt_add_of _ _ (by omega) (by omega)]
      rw [ite_eq_right (by omega), ite_eq_right (by omega)]
  · have hb' : ¬ (0 : Int64).toInt < b.toInt := fun h => hb ((lt_iff _ _).mpr h)
    have e : (Int64.minValue - b).toInt = Int64.minValue.toInt - b.toInt :=
      toInt_sub_of _ _ (by omega) (by omega)
    rw [ite_eq_right hb]
    by_cases hc : a < Int64.minValue - b
    · have hc' := (lt_iff _ _).mp hc
      rw [ite_eq_left hc]; rw [e] at hc'
      rw [ite_eq_left (by omega)]; omega
    · have hc' : ¬ a.toInt < (Int64.minValue - b).toInt := fun h => hc ((lt_iff _ _).mpr h)
      rw [ite_eq_right hc]; rw [e] at hc'
      rw [toInt_add_of _ _ (by omega) (by omega)]
      rw [ite_eq_right (by omega), ite_eq_right (by omega)]

theorem satSub_toInt (a b : Int64) :
    (satSub a b).toInt = Ref.satSub a.toInt b.toInt := by
  have ha1 := Int64.le_toInt a; have ha2 := Int64.toInt_lt a
  have hb1 := Int64.le_toInt b; have hb2 := Int64.toInt_lt b
  have hmax := Int64.toInt_maxValue; have hmin := Int64.toInt_minValue
  have h0 : (0 : Int64).toInt = 0 := rfl
  unfold satSub Ref.satSub clampI64 I64_MIN I64_MAX
  by_cases hb : b < 0
  · have hb' := (lt_iff _ _).mp hb
    have e : (Int64.maxValue + b).toInt = Int64.maxValue.toInt + b.toInt :=
      toInt_add_of _ _ (by omega) (by omega)
    rw [ite_eq_left hb]
    by_cases hc : a > Int64.maxValue + b
    · have hc' := (lt_iff _ _).mp hc
      rw [ite_eq_left hc]; rw [e] at hc'
      have : ¬ (a.toInt - b.toInt < -9223372036854775808) := by omega
      rw [ite_eq_right this, ite_eq_left (by omega)]; omega
    · have hc' : ¬ (Int64.maxValue + b).toInt < a.toInt := fun h => hc ((lt_iff _ _).mpr h)
      rw [ite_eq_right hc]; rw [e] at hc'
      rw [toInt_sub_of _ _ (by omega) (by omega)]
      rw [ite_eq_right (by omega), ite_eq_right (by omega)]
  · have hb' : ¬ b.toInt < (0 : Int64).toInt := fun h => hb ((lt_iff _ _).mpr h)
    have e : (Int64.minValue + b).toInt = Int64.minValue.toInt + b.toInt :=
      toInt_add_of _ _ (by omega) (by omega)
    rw [ite_eq_right hb]
    by_cases hc : a < Int64.minValue + b
    · have hc' := (lt_iff _ _).mp hc
      rw [ite_eq_left hc]; rw [e] at hc'
      rw [ite_eq_left (by omega)]; omega
    · have hc' : ¬ a.toInt < (Int64.minValue + b).toInt := fun h => hc ((lt_iff _ _).mpr h)
      rw [ite_eq_right hc]; rw [e] at hc'
      rw [toInt_sub_of _ _ (by omega) (by omega)]
      rw [ite_eq_right (by omega), ite_eq_right (by omega)]


/-! ## Multiplication, floor division, the EWMA and lag (formerly open property 3)

Each native operation equals its `Int` reference, the one `--selftest-arith` checks:
`satMul` is `Ref.satMul` (clamped exact product), `ewma3 e x` is
`clamp(e + floor(clamp(x - e) / 8))`, `floorTo a w` (for `w > 0`) is `clamp(floor(a / w) * w)`,
and `lagMs` is `clamp(floor(lag / 10^6), 0, u32::MAX)`. -/
theorem abs_tmod_lt (x b : Int) (hb : b ≠ 0) :
    -b.natAbs < x.tmod b ∧ x.tmod b < b.natAbs := by
  rcases Int.lt_or_gt_of_ne hb with h | h
  · have e : x.tmod b = x.tmod (-b) := (Int.tmod_neg x b).symm
    have h1 := Int.tmod_lt_of_pos x (b := -b) (by omega)
    have h2 := Int.lt_tmod_of_pos x (b := -b) (by omega)
    rw [e]; omega
  · have h1 := Int.tmod_lt_of_pos x h
    have h2 := Int.lt_tmod_of_pos x h
    omega

theorem bmod64_spec (x : Int) :
    ∃ k : Int, x.bmod (2 ^ 64) = x + k * 18446744073709551616 ∧
      -9223372036854775808 ≤ x.bmod (2 ^ 64) ∧ x.bmod (2 ^ 64) < 9223372036854775808 := by
  unfold Int.bmod
  dsimp only
  split
  · exact ⟨-(x / 18446744073709551616), by omega, by omega, by omega⟩
  · exact ⟨-(x / 18446744073709551616) - 1, by omega, by omega, by omega⟩

theorem satMul_toInt (a b : Int64) : (satMul a b).toInt = Ref.satMul a.toInt b.toInt := by
  have ha1 := Int64.le_toInt a; have ha2 := Int64.toInt_lt a
  have hb1 := Int64.le_toInt b; have hb2 := Int64.toInt_lt b
  unfold satMul Ref.satMul
  split
  · rename_i h
    simp only [Bool.or_eq_true, beq_iff_eq] at h
    rcases h with rfl | rfl <;> simp [clampI64, I64_MIN, I64_MAX]
  · rename_i h0
    simp only [Bool.or_eq_true, beq_iff_eq, not_or] at h0
    have hb0 : b.toInt ≠ 0 := fun e => h0.2 (Int64.toInt_inj.mp (by rw [e]; rfl))
    split
    · rename_i h
      simp only [Bool.and_eq_true, bne_iff_ne, ne_eq, beq_iff_eq] at h
      obtain ⟨⟨_, hb⟩, hdiv⟩ := h
      have hd := congrArg Int64.toInt hdiv
      rw [Int64.toInt_div_of_ne_right _ _ hb, Int64.toInt_mul] at hd
      rw [Int64.toInt_mul]
      have key := Int.tmod_add_tdiv_mul ((a.toInt * b.toInt).bmod (2 ^ 64)) b.toInt
      rw [hd] at key
      have hlt := abs_tmod_lt ((a.toInt * b.toInt).bmod (2 ^ 64)) b.toInt hb0
      generalize a.toInt * b.toInt = P at key hlt ⊢
      generalize ((P.bmod (2 ^ 64)).tmod b.toInt) = r at key hlt
      obtain ⟨k, hk, l1, l2⟩ := bmod64_spec P
      generalize P.bmod (2 ^ 64) = w at key hk l1 l2 ⊢
      have hn : (b.toInt.natAbs : Int) ≤ 9223372036854775808 := by omega
      unfold clampI64 I64_MIN I64_MAX
      split <;> (try split) <;> omega
    · generalize a.toInt * b.toInt = P
      have r1 : -2 ^ 63 ≤ clampI64 P := by
        unfold clampI64 I64_MIN I64_MAX; split <;> (try split) <;> omega
      have r2 : clampI64 P < 2 ^ 63 := by
        unfold clampI64 I64_MIN I64_MAX; split <;> (try split) <;> omega
      rw [Int64.toInt_ofInt_of_le r1 r2]

/-- The arithmetic shift by 3 is floor division by 8. -/
theorem shr3_toInt (d : Int64) : (d >>> 3).toInt = Int.fdiv d.toInt 8 := by
  show (BitVec.sshiftRight' d.toBitVec ((3 : Int64).toBitVec.smod 64)).toInt = _
  rw [BitVec.toInt_sshiftRight']
  have : ((3 : Int64).toBitVec.smod 64).toNat = 3 := by decide
  rw [this, Int.shiftRight_eq_div_pow, Int64.toInt_toBitVec, Int.fdiv_eq_ediv]
  simp

/-- `ewma3 e x = clamp(e + floor((clamp(x - e)) / 8))`. -/
theorem ewma3_toInt (e x : Int64) :
    (ewma3 e x).toInt = clampI64 (e.toInt + Int.fdiv (Ref.satSub x.toInt e.toInt) 8) := by
  unfold ewma3
  rw [satAdd_toInt, shr3_toInt, satSub_toInt]
  rfl

theorem toInt_sub_one_of (q : Int64) (h : -9223372036854775807 ≤ q.toInt) :
    (q - 1).toInt = q.toInt - 1 := by
  rw [Int64.toInt_sub]
  have hq := Int64.toInt_lt q
  obtain ⟨k, hk, l1, l2⟩ := bmod64_spec (q.toInt - (1 : Int64).toInt)
  have h1 : (1 : Int64).toInt = 1 := rfl
  rw [h1] at hk l1 l2 ⊢
  omega

/-- `floorTo a w = clamp(floor(a / w) * w)` for `w > 0`. -/
theorem floorTo_toInt (a w : Int64) (hw : 0 < w) :
    (floorTo a w).toInt = clampI64 (Int.fdiv a.toInt w.toInt * w.toInt) := by
  have hw' : 0 < w.toInt := Int64.lt_iff_toInt_lt.mp hw
  have hne : w ≠ -1 := by
    rintro rfl; exact absurd hw' (by decide)
  have ha1 := Int64.le_toInt a; have ha2 := Int64.toInt_lt a
  have hd := Int64.toInt_div_of_ne_right a w hne
  have hm := Int64.toInt_mod a w
  have hdef := Int.tmod_def a.toInt w.toInt
  have hb := Int.natAbs_tdiv_le_natAbs a.toInt w.toInt
  unfold floorTo
  dsimp only
  rw [satMul_toInt]
  unfold Ref.satMul
  suffices hq : (if a % w < 0 then a / w - 1 else a / w).toInt = Int.fdiv a.toInt w.toInt by
    rw [hq]
  rw [Int.fdiv_eq_tdiv]
  have hsign : w.toInt.sign = 1 := Int.sign_eq_one_of_pos hw'
  have hw0 : 0 ≤ w.toInt := Int.le_of_lt hw'
  split
  · rename_i hlt
    have hlt' : a.toInt.tmod w.toInt < 0 := by
      rw [← hm]; exact Int64.lt_iff_toInt_lt.mp hlt
    have hndvd : ¬ w.toInt ∣ a.toInt := fun h =>
      by rw [Int.dvd_iff_tmod_eq_zero.mp h] at hlt'; exact Int.lt_irrefl 0 hlt'
    have hneg : ¬ 0 ≤ a.toInt := fun h => absurd (Int.tmod_nonneg w.toInt h) (by omega)
    rw [ite_eq_right hndvd, ite_eq_right hneg]; (try rw [ite_eq_left hw0]); rw [hsign]
    have hq1 : -9223372036854775807 ≤ (a / w).toInt := by
      rw [hd]
      generalize ht : a.toInt.tdiv w.toInt = t at hdef hb
      by_cases ht' : t = -9223372036854775808
      · subst ht'
        omega
      · omega
    rw [toInt_sub_one_of _ hq1, hd]
  · rename_i hge
    have hge' : ¬ a.toInt.tmod w.toInt < 0 := by
      rw [← hm]; exact fun h => hge (Int64.lt_iff_toInt_lt.mpr h)
    rw [hd]
    by_cases hdv : w.toInt ∣ a.toInt
    · rw [ite_eq_left hdv]; omega
    · rw [ite_eq_right hdv]
      by_cases h0 : 0 ≤ a.toInt
      · rw [ite_eq_left h0]; (try rw [ite_eq_left hw0]); omega
      · exfalso
        have h1 := Int.tmod_nonneg w.toInt (a := -a.toInt) (by omega)
        rw [Int.neg_tmod] at h1
        have h2 : a.toInt.tmod w.toInt ≠ 0 := fun e => hdv (Int.dvd_of_tmod_eq_zero e)
        omega

/-- `lagMs lag = clamp(floor(lag / 1_000_000), 0, u32::MAX)`. -/
theorem lagMs_eq (lag : Int64) :
    lagMs lag = (let q := Int.fdiv lag.toInt 1000000; if q < 0 then 0 else satU32 q.toNat) := by
  unfold lagMs
  dsimp only
  have hl1 := Int64.le_toInt lag
  split
  · rename_i hle
    have hle' : lag.toInt ≤ 0 := Int64.le_iff_toInt_le.mp hle
    rw [Int.fdiv_eq_ediv]
    by_cases h0 : lag.toInt = 0
    · rw [h0]; simp [satU32]
    · rw [ite_eq_left (by omega : (lag.toInt / 1000000 - if 0 ≤ (1000000 : Int) ∨ (1000000 : Int) ∣ lag.toInt then 0 else 1) < 0)]
  · rename_i hgt
    have hgt' : 0 < lag.toInt := by
      have := Int64.lt_iff_toInt_lt.mp (Int64.not_le.mp hgt); simpa using this
    have hd := Int64.toInt_div_of_ne_right lag 1000000 (by decide)
    have e1 : (1000000 : Int64).toInt = 1000000 := rfl
    rw [e1] at hd
    rw [Int.fdiv_eq_tdiv_of_nonneg (Int.le_of_lt hgt') (by decide)]
    have hnn : 0 ≤ lag.toInt.tdiv 1000000 := by
      rw [Int.tdiv_eq_ediv_of_nonneg (Int.le_of_lt hgt')]; omega
    rw [ite_eq_right (by omega)]
    simp only [Int64.toNatClampNeg, hd]


end Plausibility
