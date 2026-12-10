import PlausibilitySpec.Codec
open Plausibility

def usage : String :=
  "usage: plausibility-lean [--reference-staleness] [--parse-floats] [input.jsonl]\n" ++
  "  reads input.jsonl (default stdin), writes output.jsonl to stdout\n" ++
  "  --reference-staleness  compute due series by scanning the table (slow reference)\n" ++
  "  --parse-floats         test mode: each stdin line is a decimal; print its bits in hex\n" ++
  "  --selftest-arith       check the Int64 saturating operations against Int references\n" ++
  "Batch mode: a line {\"kind\":\"end\"} ends one stream (echoed to the output) and the\n" ++
  "next line starts a new stream with its own config, for differential testing."

partial def loop (h : IO.FS.Stream) (out : IO.FS.Stream) (refStale : Bool) (lineNo : Nat)
    (cs : Option (Config FVal × State FVal)) (buf : String) : IO Unit := do
  let line ← h.getLine
  if line.isEmpty then out.putStr buf; return
  if line.all Char.isWhitespace then loop h out refStale (lineNo + 1) cs buf
  else if line.trimAsciiEnd == "{\"kind\":\"end\"}" then
    -- batch mode: end of one stream; echo the marker and start a fresh filter
    loop h out refStale (lineNo + 1) none (buf ++ "{\"kind\":\"end\"}\n")
  else
    match Codec.decodeLine line with
    | .error e => out.putStr buf; throw <| IO.userError s!"line {lineNo}: {e}"
    | .ok ev =>
      let (cs, buf) ← match cs, ev with
        | none, .config c =>
          if c.valid then pure ((c, State.init refStale), buf)
          else throw <| IO.userError s!"line {lineNo}: invalid initial threshold table"
        | none, _ => throw <| IO.userError s!"line {lineNo}: first line must be a config"
        | some cs, ev =>
          let ((c, st), recs) := step cs ev
          let buf := recs.foldl (fun b r => (b ++ Codec.encodeRecord r).push '\n') buf
          pure ((c, st), buf)
      if buf.utf8ByteSize > 65536 then
        out.putStr buf
        loop h out refStale (lineNo + 1) (some cs) ""
      else loop h out refStale (lineNo + 1) (some cs) buf

partial def parseFloatsLoop (h : IO.FS.Stream) (out : IO.FS.Stream) : IO Unit := do
  let line ← h.getLine
  if line.isEmpty then return
  let t := String.ofList (line.toList.filter (!·.isWhitespace))
  match Decimal.parseFloat? t with
  | some f =>
    let hex := String.ofList (Nat.toDigits 16 f.toBits.toNat)
    out.putStrLn s!"{t} {hex} {Codec.fmtFloat f}"
  | none => out.putStrLn s!"{t} error"
  parseFloatsLoop h out

/-- Compare the native `Int64` saturating operations with their `Int` reference meanings on
edge values and pseudo-random values. -/
def selftestArith : IO UInt32 := do
  let edges : List Int := [I64_MIN, I64_MIN + 1, I64_MIN + 7, -4294967296, -2147483649,
    -2147483648, -1000000, -9, -8, -7, -2, -1, 0, 1, 2, 3, 7, 8, 9, 1000000, 2147483647,
    2147483648, 4294967296, 3037000499, 3037000500, -3037000500, I64_MAX - 7, I64_MAX - 1,
    I64_MAX]
  let mut vals := edges
  let mut x : UInt64 := 0x9E3779B97F4A7C15
  for _ in [0:600] do
    x := x ^^^ (x <<< 13); x := x ^^^ (x >>> 7); x := x ^^^ (x <<< 17)
    let sh := (x &&& 63)
    vals := (Int64.ofInt (UInt64.toNat (x >>> sh)) ).toInt :: (x.toInt64.toInt) :: vals
  let mut bad := 0
  let mut n := 0
  for a in vals do
    for b in vals do
      n := n + 1
      let a6 := Int64.ofInt a
      let b6 := Int64.ofInt b
      if (satAdd a6 b6).toInt != Ref.satAdd a b then bad := bad + 1
      if (satSub a6 b6).toInt != Ref.satSub a b then bad := bad + 1
      if (satMul a6 b6).toInt != Ref.satMul a b then bad := bad + 1
      if (ewma3 a6 b6).toInt != clampI64 (a + Int.fdiv (Ref.satSub b a) 8) then bad := bad + 1
      if b > 0 && (floorTo a6 b6).toInt != clampI64 (Int.fdiv a b * b) then bad := bad + 1
    let q := Int.fdiv a 1000000
    let ref := if q < 0 then 0 else satU32 q.toNat
    if lagMs (Int64.ofInt a) != ref then bad := bad + 1
  IO.println s!"selftest-arith: {n} pairs, {bad} mismatches"
  return if bad == 0 then 0 else 1

def main (args : List String) : IO UInt32 := do
  if args.contains "--selftest-arith" then return (← selftestArith)
  let refStale := args.contains "--reference-staleness"
  let floats := args.contains "--parse-floats"
  if args.contains "--help" then IO.println usage; return 0
  let files := args.filter (!·.startsWith "--")
  let h ← match files with
    | [] => IO.getStdin
    | [p] => IO.FS.Stream.ofHandle <$> IO.FS.Handle.mk p .read
    | _ => IO.eprintln usage; return 2
  let out ← IO.getStdout
  try
    if floats then parseFloatsLoop h out else loop h out refStale 1 none ""
    out.flush
    return 0
  catch e =>
    out.flush
    IO.eprintln s!"plausibility-lean: {e}"
    return 1
