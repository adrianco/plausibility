/-!
# Correctly rounded decimal <-> binary64 conversion

Lean's `Float.ofScientific` truncates intermediate results, so it is not correctly rounded on
hard cases. Here the decimal `M × 10^E` is converted exactly as a rational `N / D` with `Nat`
arithmetic and rounded to nearest, ties to even, to 53 bits (with subnormals and overflow to
infinity), which is what Rust's `str::parse::<f64>` and Go's `strconv.ParseFloat` do.

Output uses the shortest of 15, 16 or 17 correctly rounded significant digits that parses back
to the same bits; conformance compares parsed values, so this need not be the shortest
round-trip form.
-/
namespace Plausibility.Decimal

def TWO52 : Nat := 4503599627370496
def TWO53 : Nat := 9007199254740992

/-- Bits of the positive double nearest to `N / D` (`N > 0`, `D > 0`), ties to even. -/
def roundRatio (N D : Nat) : UInt64 :=
  let quot (k : Int) : Nat × Nat × Nat :=
    if k ≥ 0 then
      let den := D <<< k.toNat
      (N / den, N % den, den)
    else
      let num := N <<< (-k).toNat
      (num / D, num % D, D)
  let k0 : Int := (N.log2 : Int) - (D.log2 : Int) - 52
  let k1 := if (quot k0).1 < TWO52 then k0 - 1 else k0
  let k := if k1 < -1074 then -1074 else k1
  let (q, r, den) := quot k
  let q := if 2 * r > den || (2 * r == den && q % 2 == 1) then q + 1 else q
  let (q, k) := if q == TWO53 then (TWO52, k + 1) else (q, k)
  if q < TWO52 then
    -- subnormal (only possible with k = -1074): the bits are the significand
    q.toUInt64
  else
    let biased := k + 1075
    if biased ≥ 2047 then 0x7ff0000000000000
    else ((biased.toNat <<< 52) ||| (q - TWO52)).toUInt64

def pow10Table : Array Float :=
  (List.range 23).toArray.map fun i => Float.ofBits (roundRatio (10 ^ i) 1)

/-- Nearest double to `M × 10^E` (`M ≥ 0`), with sign. -/
def ofDecimal (neg : Bool) (M : Nat) (E : Int) : Float :=
  let mag : Float :=
    if M == 0 then 0.0
    else if M < TWO53 && E.natAbs ≤ 22 then
      -- Clinger's fast path: both operands exact, one correctly rounded IEEE operation
      let m := M.toUInt64.toFloat
      if E ≥ 0 then m * pow10Table[E.toNat]! else m / pow10Table[E.natAbs]!
    else
      -- avoid huge powers of ten: beyond these bounds the result is 0 or infinity
      let big := E.natAbs > 400 &&
        (let nd : Int := (toString M).length; E + nd > 310 || E + nd < -325)
      if big then (if E > 0 then Float.ofBits 0x7ff0000000000000 else 0.0)
      else if E ≥ 0 then Float.ofBits (roundRatio (M * 10 ^ E.toNat) 1)
      else Float.ofBits (roundRatio M (10 ^ E.natAbs))
  if neg then Float.ofBits (mag.toBits ||| 0x8000000000000000) else mag

@[inline] private def isDigitB (c : UInt8) : Bool := 48 ≤ c && c ≤ 57

/-- Digits from `i`: (value, number of digits, end index). -/
private partial def digits (b : ByteArray) (i : Nat) (acc n : Nat) : Nat × Nat × Nat :=
  if i < b.size && isDigitB (b.get! i) then
    digits b (i + 1) (acc * 10 + (b.get! i - 48).toNat) (n + 1)
  else (acc, n, i)

/-- Parse a JSON number (`-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`) as a double. -/
def parseFloat? (s : String) : Option Float := Id.run do
  let b := s.toUTF8
  let mut i := 0
  let neg := b.size > 0 && b.get! 0 == 45
  if neg then i := 1
  let (ip, ni, j) := digits b i 0 0
  if ni == 0 then return none
  i := j
  let mut M := ip
  let mut nf := 0
  if i < b.size && b.get! i == 46 then
    let (fp, n, j) := digits b (i + 1) ip 0
    if n == 0 then return none
    M := fp; nf := n; i := j
  let mut exp : Int := 0
  if i < b.size && (b.get! i == 101 || b.get! i == 69) then
    i := i + 1
    let mut eneg := false
    if i < b.size && b.get! i == 45 then eneg := true; i := i + 1
    else if i < b.size && b.get! i == 43 then i := i + 1
    let (ev, n, j) := digits b i 0 0
    if n == 0 then return none
    i := j
    -- exponents beyond this bound give 0 or infinity whatever the digits
    let ev := min ev 100000
    exp := if eneg then -(ev : Int) else ev
  if i != b.size then return none
  return some (ofDecimal neg M (exp - nf))

/-- `10^k ≤ N / D` -/
private def gePow (N D : Nat) (k : Int) : Bool :=
  if k ≥ 0 then N ≥ D * 10 ^ k.toNat else N * 10 ^ k.natAbs ≥ D

/-- `p` significant digits of `N / D` correctly rounded (ties to even), and the decimal
exponent of the first digit. -/
def roundDigits (N D p : Nat) : Nat × Int := Id.run do
  let l : Int := (N.log2 : Int) - (D.log2 : Int)
  let mut k : Int := (l * 30103).fdiv 100000
  -- adjust so that 10^k ≤ N/D < 10^(k+1)
  while !gePow N D k do k := k - 1
  while gePow N D (k + 1) do k := k + 1
  let s : Int := (p : Int) - 1 - k
  let (num, den) := if s ≥ 0 then (N * 10 ^ s.toNat, D) else (N, D * 10 ^ s.natAbs)
  let q := num / den
  let r := num % den
  let q := if 2 * r > den || (2 * r == den && q % 2 == 1) then q + 1 else q
  if q == 10 ^ p then return (q / 10, k + 1) else return (q, k)

private def stripZeros (s : String) : String :=
  let cs := s.toList.reverse.dropWhile (· == '0')
  if cs.isEmpty then "0" else String.ofList cs.reverse

/-- Render digits `d₁d₂…` with first-digit exponent `k` as a JSON number. -/
def render (neg : Bool) (digits : String) (k : Int) : String :=
  let sign := if neg then "-" else ""
  let ds := digits.toList
  let n := ds.length
  let zeros (m : Nat) : List Char := List.replicate m '0'
  let body : List Char :=
    if 0 ≤ k && k < 17 then
      let kn := k.toNat
      if n ≤ kn + 1 then ds ++ zeros (kn + 1 - n) ++ ['.', '0']
      else ds.take (kn + 1) ++ ['.'] ++ ds.drop (kn + 1)
    else if -6 ≤ k && k < 0 then
      ['0', '.'] ++ zeros (k.natAbs - 1) ++ ds
    else
      let mant := if n == 1 then ds else ds.take 1 ++ ['.'] ++ ds.drop 1
      mant ++ ['e'] ++ (toString k).toList
  sign ++ String.ofList body

/-- A JSON number that parses back to exactly `v` (finite `v`). -/
def formatFinite (v : Float) : String :=
  let b := v.toBits
  let neg := (b >>> 63) == 1
  if b &&& 0x7fffffffffffffff == 0 then (if neg then "-0.0" else "0.0")
  else
    let a := v.abs
    if a < 9007199254740992.0 && a.floor == a then
      (if neg then "-" else "") ++ toString a.toUInt64.toNat ++ ".0"
    else
      let e := ((b >>> 52) &&& 0x7ff).toNat
      let f := (b &&& 0x000fffffffffffff).toNat
      let (m, e2) : Nat × Int := if e == 0 then (f, -1074) else (f + TWO52, (e : Int) - 1075)
      let (N, D) := if e2 ≥ 0 then (m <<< e2.toNat, 1) else (m, 1 <<< e2.natAbs)
      let attempt (p : Nat) : String :=
        let (q, k) := roundDigits N D p
        render neg (stripZeros (toString q)) k
      let s15 := attempt 15
      if (parseFloat? s15).map (·.toBits) == some b then s15
      else
        let s16 := attempt 16
        if (parseFloat? s16).map (·.toBits) == some b then s16 else attempt 17

end Plausibility.Decimal
