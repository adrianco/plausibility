/-!
# Minimal JSON reader

Numbers are kept as their source text so that they can be converted exactly (integers) or
correctly rounded (doubles, see `Decimal`), and so that `-0.0` keeps its sign.
-/
namespace Plausibility.Json

inductive JVal
  | null
  | bool (b : Bool)
  | num (text : String)
  | str (s : String)
  | arr (a : Array JVal)
  | obj (kvs : Array (String × JVal))
  deriving Inhabited

def JVal.get? (v : JVal) (k : String) : Option JVal :=
  match v with
  | .obj kvs => (kvs.find? (·.1 == k)).map (·.2)
  | _ => none

structure P where
  b : ByteArray
  i : Nat

abbrev PM := StateT P (Except String)

private def peek : PM (Option UInt8) := do
  let s ← get
  return if h : s.i < s.b.size then some s.b[s.i] else none

private def adv : PM Unit := modify fun s => { s with i := s.i + 1 }

private partial def ws : PM Unit := do
  match ← peek with
  | some c => if c == 32 || c == 9 || c == 10 || c == 13 then adv; ws else pure ()
  | none => pure ()

private def expect (c : UInt8) : PM Unit := do
  ws
  match ← peek with
  | some d => if c == d then adv else throw s!"expected '{Char.ofNat c.toNat}'"
  | none => throw "unexpected end of input"

private def hexVal (c : UInt8) : Option Nat :=
  if 48 ≤ c && c ≤ 57 then some (c.toNat - 48)
  else if 97 ≤ c && c ≤ 102 then some (c.toNat - 87)
  else if 65 ≤ c && c ≤ 70 then some (c.toNat - 55)
  else none

private partial def strBody (acc : ByteArray) : PM String := do
  match ← peek with
  | none => throw "unterminated string"
  | some 34 => adv; match String.fromUTF8? acc with
    | some s => return s
    | none => throw "invalid UTF-8"
  | some 92 =>
    adv
    match ← peek with
    | some c =>
      adv
      let simple : Option UInt8 := match c with
        | 34 => some 34 | 92 => some 92 | 47 => some 47 | 98 => some 8 | 102 => some 12
        | 110 => some 10 | 114 => some 13 | 116 => some 9 | _ => none
      match simple with
      | some d => strBody (acc.push d)
      | none =>
        if c == 117 then
          let mut v := 0
          for _ in [0:4] do
            match (← peek).bind hexVal with
            | some h => v := v * 16 + h; adv
            | none => throw "bad \\u escape"
          strBody (acc ++ (String.singleton (Char.ofNat v)).toUTF8)
        else throw "bad escape"
    | none => throw "unterminated string"
  | some c => adv; strBody (acc.push c)

private def isNumByte (c : UInt8) : Bool :=
  (48 ≤ c && c ≤ 57) || c == 45 || c == 43 || c == 46 || c == 101 || c == 69

private partial def numBody (acc : ByteArray) : PM String := do
  match ← peek with
  | some c => if isNumByte c then adv; numBody (acc.push c)
              else return String.fromUTF8! acc
  | none => return String.fromUTF8! acc

private def lit (w : String) (v : JVal) : PM JVal := do
  for c in w.toUTF8 do
    match ← peek with
    | some d => if c == d then adv else throw s!"bad literal"
    | none => throw "bad literal"
  return v

mutual
private partial def value : PM JVal := do
  ws
  match ← peek with
  | some 123 => adv; object #[]
  | some 91 => adv; array #[]
  | some 34 => adv; return .str (← strBody ByteArray.empty)
  | some 116 => lit "true" (.bool true)
  | some 102 => lit "false" (.bool false)
  | some 110 => lit "null" .null
  | some c => if isNumByte c then return .num (← numBody ByteArray.empty)
              else throw s!"unexpected character '{Char.ofNat c.toNat}'"
  | none => throw "unexpected end of input"

private partial def object (acc : Array (String × JVal)) : PM JVal := do
  ws
  if (← peek) == some 125 && acc.isEmpty then adv; return .obj acc
  expect 34
  let k ← strBody ByteArray.empty
  expect 58
  let v ← value
  ws
  match ← peek with
  | some 44 => adv; object (acc.push (k, v))
  | some 125 => adv; return .obj (acc.push (k, v))
  | _ => throw "expected ',' or '}'"

private partial def array (acc : Array JVal) : PM JVal := do
  ws
  if (← peek) == some 93 && acc.isEmpty then adv; return .arr acc
  let v ← value
  ws
  match ← peek with
  | some 44 => adv; array (acc.push v)
  | some 93 => adv; return .arr (acc.push v)
  | _ => throw "expected ',' or ']'"
end

def parse (s : String) : Except String JVal := do
  let (v, st) ← (do let v ← value; ws; return v : PM JVal).run ⟨s.toUTF8, 0⟩
  if st.i < st.b.size then throw "trailing characters"
  return v

end Plausibility.Json
