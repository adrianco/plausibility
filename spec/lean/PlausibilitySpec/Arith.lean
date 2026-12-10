/-!
# Integer arithmetic (hot-path.md section 1)

Times are `Int64` with saturating operations written natively (no wrap-around is ever
observable). `Ref` gives the reference meaning of each operation on mathematical integers
(clamp the exact result to the `i64` range); `satAdd_toInt`, `satSub_toInt` and
`satMul_toInt` (in `Proofs/Arith.lean`) relate the native operations to it.
Unsigned counters are natural numbers clamped to their stated width.
-/
namespace Plausibility

def I64_MIN : Int := -9223372036854775808
def I64_MAX : Int := 9223372036854775807
def U32_MAX : Nat := 4294967295
def U64_MAX : Nat := 18446744073709551615

/-- Clamp to the `i64` range: the meaning of a saturating `i64` operation. -/
def clampI64 (x : Int) : Int :=
  if x < I64_MIN then I64_MIN else if x > I64_MAX then I64_MAX else x

namespace Ref
def satAdd (a b : Int) : Int := clampI64 (a + b)
def satSub (a b : Int) : Int := clampI64 (a - b)
def satMul (a b : Int) : Int := clampI64 (a * b)
end Ref

/-- Saturating `i64` addition. -/
@[inline] def satAdd (a b : Int64) : Int64 :=
  if b > 0 then (if a > Int64.maxValue - b then Int64.maxValue else a + b)
  else (if a < Int64.minValue - b then Int64.minValue else a + b)

/-- Saturating `i64` subtraction. -/
@[inline] def satSub (a b : Int64) : Int64 :=
  if b < 0 then (if a > Int64.maxValue + b then Int64.maxValue else a - b)
  else (if a < Int64.minValue + b then Int64.minValue else a - b)

/-- Saturating `i64` multiplication: the wrapped product is used when dividing it back by `b`
recovers `a` (no overflow; the `-1` cases are excluded because `MIN / -1` overflows),
otherwise the exact product is clamped through `Int`. -/
@[inline] def satMul (a b : Int64) : Int64 :=
  if a == 0 || b == 0 then 0
  else if a != -1 && b != -1 && (a * b) / b == a then a * b
  else Int64.ofInt (clampI64 (a.toInt * b.toInt))

@[inline] def satU32 (n : Nat) : Nat := if n > U32_MAX then U32_MAX else n
@[inline] def satU64 (n : Nat) : Nat := if n > U64_MAX then U64_MAX else n

/-- `ewma(e, x, 3) = e + floor((x - e) / 8)` with saturating subtraction; the arithmetic shift
is floor division by 8. -/
@[inline] def ewma3 (e x : Int64) : Int64 := satAdd e (satSub x e >>> 3)

/-- `a` floored to a multiple of `w` (`w > 0`), saturating. -/
@[inline] def floorTo (a w : Int64) : Int64 :=
  let q := a / w
  let q := if a % w < 0 then q - 1 else q
  satMul q w

/-- `clamp(lag / 1_000_000, 0, u32::MAX)` with floor division (section 6.7). -/
def lagMs (lag : Int64) : Nat :=
  if lag ≤ 0 then 0 else satU32 (lag / 1000000).toNatClampNeg

end Plausibility
