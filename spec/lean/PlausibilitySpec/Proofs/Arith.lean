import PlausibilitySpec.Arith
/-!
# The native `Int64` saturating operations agree with their reference meaning

`Ref.satAdd a b = clamp(a + b)` on mathematical integers, and likewise for subtraction. These
are used for every deadline, window boundary, lag and EWMA. Multiplication, floor division and
the EWMA shift are checked against their references by `plausibility-lean --selftest-arith`
(README, open properties).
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

end Plausibility
