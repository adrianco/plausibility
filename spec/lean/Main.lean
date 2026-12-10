import PlausibilitySpec.Codec
open Plausibility

def usage : String :=
  "usage: plausibility-lean [--reference-staleness] [--parse-floats] [input.jsonl]\n" ++
  "  reads input.jsonl (default stdin), writes output.jsonl to stdout\n" ++
  "  --reference-staleness  compute due series by scanning the table (slow reference)\n" ++
  "  --parse-floats         test mode: each stdin line is a decimal; print its bits in hex"

partial def loop (h : IO.FS.Stream) (out : IO.FS.Stream) (refStale : Bool) (lineNo : Nat)
    (cs : Option (Config Float × State Float)) : IO Unit := do
  let line ← h.getLine
  if line.isEmpty then return
  if line.all Char.isWhitespace then loop h out refStale (lineNo + 1) cs
  else
    match Codec.decodeLine line with
    | .error e => throw <| IO.userError s!"line {lineNo}: {e}"
    | .ok ev =>
      let cs ← match cs, ev with
        | none, .config c => pure (c, State.init refStale)
        | none, _ => throw <| IO.userError s!"line {lineNo}: first line must be a config"
        | some cs, ev =>
          let ((c, st), recs) := step cs ev
          for r in recs do out.putStrLn (Codec.encodeRecord r)
          pure (c, st)
      loop h out refStale (lineNo + 1) (some cs)

partial def parseFloatsLoop (h : IO.FS.Stream) (out : IO.FS.Stream) : IO Unit := do
  let line ← h.getLine
  if line.isEmpty then return
  let t := String.ofList (line.toList.filter (!·.isWhitespace))
  match Decimal.parseFloat? t with
  | some f =>
    let hex := String.ofList (Nat.toDigits 16 f.toBits.toNat)
    out.putStrLn s!"{t} {hex} {Codec.fmtF64 f}"
  | none => out.putStrLn s!"{t} error"
  parseFloatsLoop h out

def main (args : List String) : IO UInt32 := do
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
    if floats then parseFloatsLoop h out else loop h out refStale 1 none
    out.flush
    return 0
  catch e =>
    out.flush
    IO.eprintln s!"plausibility-lean: {e}"
    return 1
