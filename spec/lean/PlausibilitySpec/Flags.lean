/-!
# Flags, actions, rungs and confidence (hot-path.md section 8)
-/
namespace Plausibility

abbrev Flags := UInt16

namespace Flag
def MISSING      : Flags := 0x0001
def ZEROED       : Flags := 0x0002
def OVERFLOW     : Flags := 0x0004
def CORRUPT      : Flags := 0x0008
def OUT_OF_ORDER : Flags := 0x0010
def TOO_RAPID    : Flags := 0x0020
def INFREQUENT   : Flags := 0x0040
def DELAYED      : Flags := 0x0080
def COORDINATION : Flags := 0x0100
def DEGRADATION  : Flags := 0x0200
def UNCHECKED    : Flags := 0x0400
def SUMMARISED   : Flags := 0x0800
/-- Hazard bits 0 to 9. -/
def HAZARDS      : Flags := 0x03FF
/-- Cold-path bits 1, 3, 8, 9. -/
def COLD_MASK    : Flags := 0x030A
end Flag

/-- `f` has (any bit of) flag `b`. -/
@[inline] def hasFlag (f b : Flags) : Bool := (f &&& b) != 0

/-- `a` is a subset of `b` as bit sets. -/
def Flags.subset (a b : Flags) : Prop := a &&& b = a

/-- `b` when `c`, else no bits. -/
@[inline] def bitIf (c : Bool) (b : Flags) : Flags := if c then b else 0

inductive Rung | pass | dedup | summarise | sample
  deriving Repr, DecidableEq, Inhabited

def Rung.toNat : Rung → Nat
  | .pass => 0 | .dedup => 1 | .summarise => 2 | .sample => 3

/-- One rung down, saturating at `pass`. -/
def Rung.down : Rung → Rung
  | .pass => .pass | .dedup => .pass | .summarise => .dedup | .sample => .summarise

def Rung.max (a b : Rung) : Rung := if a.toNat ≥ b.toNat then a else b

def Rung.name : Rung → String
  | .pass => "pass" | .dedup => "dedup" | .summarise => "summarise" | .sample => "sample"

inductive Action | pass | annotate | dedup | summarise | sample | missing
  deriving Repr, DecidableEq, Inhabited

def Action.name : Action → String
  | .pass => "pass" | .annotate => "annotate" | .dedup => "dedup"
  | .summarise => "summarise" | .sample => "sample" | .missing => "missing"

/-- Sum of penalties for the flags set (section 8). -/
def penalty (f : Flags) : Nat :=
  (if hasFlag f Flag.CORRUPT then 200 else 0) +
  (if hasFlag f Flag.OVERFLOW then 160 else 0) +
  (if hasFlag f Flag.ZEROED then 160 else 0) +
  (if hasFlag f Flag.MISSING then 128 else 0) +
  (if hasFlag f Flag.OUT_OF_ORDER then 96 else 0) +
  (if hasFlag f Flag.COORDINATION then 96 else 0) +
  (if hasFlag f Flag.DELAYED then 64 else 0) +
  (if hasFlag f Flag.DEGRADATION then 64 else 0) +
  (if hasFlag f Flag.INFREQUENT then 48 else 0) +
  (if hasFlag f Flag.UNCHECKED then 32 else 0) +
  (if hasFlag f Flag.TOO_RAPID then 16 else 0)

/-- `255` minus the penalties, saturating at 0 (`Nat` subtraction truncates). -/
def confidence (f : Flags) : Nat := 255 - penalty f

end Plausibility
