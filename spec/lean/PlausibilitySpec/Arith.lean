/-!
# Integer arithmetic (hot-path.md section 1)

Times are modelled as mathematical integers clamped to the `i64` range after every
operation, which is exactly saturating `i64` arithmetic. Unsigned counters are natural
numbers clamped to their stated width. Floor division is `Int.fdiv`.
-/
namespace Plausibility

def I64_MIN : Int := -9223372036854775808
def I64_MAX : Int := 9223372036854775807
def U32_MAX : Nat := 4294967295
def U64_MAX : Nat := 18446744073709551615

/-- Clamp to the `i64` range: the result of a saturating `i64` operation. -/
@[inline] def clampI64 (x : Int) : Int :=
  if x < I64_MIN then I64_MIN else if x > I64_MAX then I64_MAX else x

@[inline] def satAdd (a b : Int) : Int := clampI64 (a + b)
@[inline] def satSub (a b : Int) : Int := clampI64 (a - b)
@[inline] def satMul (a b : Int) : Int := clampI64 (a * b)

@[inline] def satU32 (n : Nat) : Nat := if n > U32_MAX then U32_MAX else n
@[inline] def satU64 (n : Nat) : Nat := if n > U64_MAX then U64_MAX else n

/-- `ewma(e, x, s) = e + floor((x - e) / 2^s)`, with saturating subtraction (section 1).
The final addition cannot leave the `i64` range for in-range inputs; it is clamped anyway. -/
@[inline] def ewma (e x : Int) (s : Nat) : Int :=
  clampI64 (e + Int.fdiv (satSub x e) ((2 : Int) ^ s))

/-- The smoothing shift `s = 3` (section 3). -/
def EWMA_SHIFT : Nat := 3

/-- `a` floored to a multiple of `w` (`w > 0`), saturating. -/
@[inline] def floorTo (a w : Int) : Int := clampI64 (Int.fdiv a w * w)

/-- `clamp(lag / 1_000_000, 0, u32::MAX)` with floor division (section 6.7). -/
def lagMs (lag : Int) : Nat :=
  let q := Int.fdiv lag 1000000
  if q < 0 then 0 else satU32 q.toNat

end Plausibility
