import PlausibilitySpec.Arith
import PlausibilitySpec.Value
/-!
# Summary sketch (hot-path.md section 7.4)
-/
namespace Plausibility

def SKETCH_BINS : Nat := 64

structure Sketch where
  zero : Nat := 0
  negative : Nat := 0
  nonfinite : Nat := 0
  /-- `(index, count)` sorted by strictly increasing index, at most 64 entries. -/
  bins : Array (Nat × Nat) := #[]
  deriving Repr, Inhabited

/-- Bucket index of a finite positive value from its bit pattern: `e × 32 + m`. -/
def sketchIndex (b : UInt64) : Nat :=
  let e := (b >>> 52) &&& 0x7ff
  let m := (b >>> 47) &&& 0x1f
  e.toNat * 32 + m.toNat

/-- Insert `idx` into sorted `bins`: bump its count, or insert a new bin keeping order. -/
def insertBin (bins : Array (Nat × Nat)) (idx : Nat) : Array (Nat × Nat) := Id.run do
  let mut out : Array (Nat × Nat) := Array.mkEmpty (bins.size + 1)
  let mut done := false
  for (i, c) in bins do
    if done then
      out := out.push (i, c)
    else if i == idx then
      out := out.push (i, satU32 (c + 1)); done := true
    else if i > idx then
      out := out.push (idx, 1); out := out.push (i, c); done := true
    else
      out := out.push (i, c)
  if !done then out := out.push (idx, 1)
  return out

/-- When a new index makes 65 bins, the two lowest merge into the lower index. -/
def collapse (bins : Array (Nat × Nat)) : Array (Nat × Nat) :=
  if bins.size > SKETCH_BINS then
    match bins[0]?, bins[1]? with
    | some (i0, c0), some (_, c1) => #[(i0, satU32 (c0 + c1))] ++ bins.extract 2 bins.size
    | _, _ => bins
  else bins

def Sketch.insert {V : Type} [ValueOps V] (s : Sketch) (v : V) : Sketch :=
  if ValueOps.isNaN v || ValueOps.isInf v then { s with nonfinite := satU32 (s.nonfinite + 1) }
  else if ValueOps.eq v ValueOps.zero then { s with zero := satU32 (s.zero + 1) }
  else if ValueOps.lt v ValueOps.zero then { s with negative := satU32 (s.negative + 1) }
  else { s with bins := collapse (insertBin s.bins (sketchIndex (ValueOps.bits v))) }

end Plausibility
