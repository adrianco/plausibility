/-!
# Sample values (hot-path.md section 1, ADR 5)

The model is parameterised over the value type. `ValueOps` lists exactly the operations the
specification permits on values: IEEE comparisons, classification, bit-pattern equality, the
single subtraction (and absolute value, a sign-bit clear) used by `max_step`, and the
addition used by the summary `sum`. No laws are assumed: every property proved about the
generic model holds for any implementation of these operations, IEEE or not.
-/
namespace Plausibility

class ValueOps (V : Type) where
  /-- IEEE `<` -/
  lt : V → V → Bool
  /-- IEEE `==` -/
  eq : V → V → Bool
  /-- bit-pattern equality -/
  bitsEq : V → V → Bool
  isNaN : V → Bool
  isInf : V → Bool
  /-- sign bit set -/
  signBit : V → Bool
  /-- IEEE subtraction (only for `max_step`) -/
  sub : V → V → V
  /-- absolute value (sign-bit clear) -/
  abs : V → V
  /-- IEEE addition (only for the summary `sum`) -/
  add : V → V → V
  /-- `+0.0`, the initial summary sum and the comparison point for sign checks -/
  zero : V
  /-- a NaN, the initial `last_value` -/
  nan : V
  /-- the 64-bit pattern (used only for the sketch index) -/
  bits : V → UInt64

namespace ValueOps
variable {V : Type} [ValueOps V]
def isFinite (v : V) : Bool := !isNaN v && !isInf v
def isPosInf (v : V) : Bool := isInf v && !signBit v
def isNegInf (v : V) : Bool := isInf v && signBit v
end ValueOps

/-- The executable instance: Lean's `Float` is IEEE 754 binary64. -/
instance : ValueOps Float where
  lt a b := decide (a < b)
  eq a b := a == b
  bitsEq a b := a.toBits == b.toBits
  isNaN := Float.isNaN
  isInf := Float.isInf
  signBit a := (a.toBits >>> 63) == 1
  sub a b := a - b
  abs := Float.abs
  add a b := a + b
  zero := 0.0
  nan := Float.ofBits 0x7ff8000000000000
  bits := Float.toBits

/-- The executable value type: a `Float` with the JSON text it was read from (empty for values
the filter computes). Every operation is the `Float` one; the text is used only to echo input
values on output, which parses back to the same bits because input conversion is correctly
rounded. -/
structure FVal where
  f : Float
  text : String := ""

instance : ValueOps FVal where
  lt a b := decide (a.f < b.f)
  eq a b := a.f == b.f
  bitsEq a b := a.f.toBits == b.f.toBits
  isNaN a := a.f.isNaN
  isInf a := a.f.isInf
  signBit a := (a.f.toBits >>> 63) == 1
  sub a b := ⟨a.f - b.f, ""⟩
  abs a := ⟨a.f.abs, ""⟩
  add a b := ⟨a.f + b.f, ""⟩
  zero := ⟨0.0, ""⟩
  nan := ⟨Float.ofBits 0x7ff8000000000000, ""⟩
  bits a := a.f.toBits

instance : Inhabited FVal := ⟨⟨0.0, ""⟩⟩

end Plausibility
