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

/-! Index-passing recursive descent over the UTF-8 bytes. -/


@[inline] private def byte (b : ByteArray) (i : Nat) : UInt8 := b.get! i

private partial def ws (b : ByteArray) (i : Nat) : Nat :=
  if i < b.size then
    let c := byte b i
    if c == 32 || c == 9 || c == 10 || c == 13 then ws b (i + 1) else i
  else i

private def hexVal (c : UInt8) : Option Nat :=
  if 48 ≤ c && c ≤ 57 then some (c.toNat - 48)
  else if 97 ≤ c && c ≤ 102 then some (c.toNat - 87)
  else if 65 ≤ c && c ≤ 70 then some (c.toNat - 55)
  else none

/-- String body with escapes, from `i` (after the opening quote). -/
private partial def strSlow (b : ByteArray) (i : Nat) (acc : ByteArray) : Except String (String × Nat) :=
  if i ≥ b.size then throw "unterminated string" else
  let c := byte b i
  if c == 34 then
    match String.fromUTF8? acc with
    | some s => pure (s, i + 1)
    | none => throw "invalid UTF-8"
  else if c == 92 then
    if i + 1 ≥ b.size then throw "unterminated string" else
    let d := byte b (i + 1)
    let simple : Option UInt8 := match d with
      | 34 => some 34 | 92 => some 92 | 47 => some 47 | 98 => some 8 | 102 => some 12
      | 110 => some 10 | 114 => some 13 | 116 => some 9 | _ => none
    match simple with
    | some e => strSlow b (i + 2) (acc.push e)
    | none =>
      if d == 117 && i + 5 < b.size then
        match hexVal (byte b (i+2)), hexVal (byte b (i+3)), hexVal (byte b (i+4)),
              hexVal (byte b (i+5)) with
        | some h1, some h2, some h3, some h4 =>
          strSlow b (i + 6) (acc ++ (String.singleton (Char.ofNat
            (((h1 * 16 + h2) * 16 + h3) * 16 + h4))).toUTF8)
        | _, _, _, _ => throw "bad \\u escape"
      else throw "bad escape"
  else strSlow b (i + 1) (acc.push c)

/-- String from `i` (after the opening quote): fast path with no escapes. -/
private partial def str (b : ByteArray) (i : Nat) : Except String (String × Nat) :=
  let rec scan (j : Nat) : Option Nat :=
    if j ≥ b.size then none
    else let c := byte b j
      if c == 34 then some j else if c == 92 then none else scan (j + 1)
  match scan i with
  | some j => match String.fromUTF8? (b.extract i j) with
    | some s => pure (s, j + 1)
    | none => throw "invalid UTF-8"
  | none => strSlow b i ByteArray.empty

private def isNumByte (c : UInt8) : Bool :=
  (48 ≤ c && c ≤ 57) || c == 45 || c == 43 || c == 46 || c == 101 || c == 69

private partial def numEnd (b : ByteArray) (i : Nat) : Nat :=
  if i < b.size && isNumByte (byte b i) then numEnd b (i + 1) else i

private def lit (b : ByteArray) (i : Nat) (w : String) (v : JVal) : Except String (JVal × Nat) :=
  let wb := w.toUTF8
  if i + wb.size ≤ b.size && b.extract i (i + wb.size) == wb then pure (v, i + wb.size)
  else throw "bad literal"

mutual
private partial def value (b : ByteArray) (i : Nat) : Except String (JVal × Nat) :=
  let i := ws b i
  if i ≥ b.size then throw "unexpected end of input" else
  let c := byte b i
  if c == 123 then object b (i + 1) #[]
  else if c == 91 then array b (i + 1) #[]
  else if c == 34 then do let (s, j) ← str b (i + 1); pure (.str s, j)
  else if c == 116 then lit b i "true" (.bool true)
  else if c == 102 then lit b i "false" (.bool false)
  else if c == 110 then lit b i "null" .null
  else if isNumByte c then
    let j := numEnd b i
    pure (.num (String.fromUTF8! (b.extract i j)), j)
  else throw s!"unexpected character '{Char.ofNat c.toNat}'"

private partial def object (b : ByteArray) (i : Nat) (acc : Array (String × JVal)) : Except String (JVal × Nat) := do
  let i := ws b i
  if i < b.size && byte b i == 125 && acc.isEmpty then return (.obj acc, i + 1)
  if !(i < b.size && byte b i == 34) then throw "expected '\"'"
  let (k, i) ← str b (i + 1)
  let i := ws b i
  if !(i < b.size && byte b i == 58) then throw "expected ':'"
  let (v, i) ← value b (i + 1)
  let i := ws b i
  if i < b.size && byte b i == 44 then object b (i + 1) (acc.push (k, v))
  else if i < b.size && byte b i == 125 then return (.obj (acc.push (k, v)), i + 1)
  else throw "expected ',' or '}'"

private partial def array (b : ByteArray) (i : Nat) (acc : Array JVal) : Except String (JVal × Nat) := do
  let i := ws b i
  if i < b.size && byte b i == 93 && acc.isEmpty then return (.arr acc, i + 1)
  let (v, i) ← value b i
  let i := ws b i
  if i < b.size && byte b i == 44 then array b (i + 1) (acc.push v)
  else if i < b.size && byte b i == 93 then return (.arr (acc.push v), i + 1)
  else throw "expected ',' or ']'"
end

def parse (s : String) : Except String JVal := do
  let b := s.toUTF8
  let (v, i) ← value b 0
  if ws b i < b.size then throw "trailing characters"
  return v

end Plausibility.Json
