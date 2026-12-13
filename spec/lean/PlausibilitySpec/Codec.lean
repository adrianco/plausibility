import PlausibilitySpec.Model
import PlausibilitySpec.Json
import PlausibilitySpec.Decimal
/-!
# input.jsonl / output.jsonl codec (docs/spec/formats.md)
-/
namespace Plausibility.Codec
open Plausibility Json

abbrev D := Except String

def num? (v : JVal) : Option String := match v with | .num t => some t | _ => none

/-- An integer JSON number (no fraction or exponent). -/
def toInt (what : String) (v : JVal) : D Int := do
  let some t := num? v | throw s!"{what}: expected integer"
  let b := t.toUTF8
  let neg := b.size > 0 && b.get! 0 == 45
  let start := if neg then 1 else 0
  if b.size ≤ start then throw s!"{what}: expected integer, got {t}"
  let mut n : Nat := 0
  for i in [start:b.size] do
    let c := b.get! i
    if c < 48 || c > 57 then throw s!"{what}: expected integer, got {t}"
    n := n * 10 + (c - 48).toNat
  return if neg then -(n : Int) else n

def toI64 (what : String) (v : JVal) : D Int64 := do
  let x ← toInt what v
  if x < I64_MIN || x > I64_MAX then throw s!"{what}: out of i64 range"
  return Int64.ofInt x

def toNatBounded (what : String) (bound : Nat) (v : JVal) : D Nat := do
  let x ← toInt what v
  if x < 0 || x > bound then throw s!"{what}: out of range"
  return x.toNat

/-- A u64 encoded as a decimal string (or, leniently, a JSON integer). -/
def toU64 (what : String) (v : JVal) : D UInt64 := do
  let t ← match v with
    | .str s => pure s
    | .num t => pure t
    | _ => throw s!"{what}: expected decimal string"
  if t.isEmpty || !t.all Char.isDigit then throw s!"{what}: expected decimal string"
  let n := t.foldl (fun a c => a * 10 + (c.toNat - 48)) 0
  if n > U64_MAX then throw s!"{what}: out of u64 range"
  return n.toUInt64

def toF64 (what : String) (v : JVal) : D FVal := do
  match v with
  | .num t => match Decimal.parseFloat? t with
    | some f => return ⟨f, t⟩
    | none => throw s!"{what}: bad number {t}"
  | .str "NaN" => return ⟨Float.ofBits 0x7ff8000000000000, "\"NaN\""⟩
  | .str "+Inf" => return ⟨Float.ofBits 0x7ff0000000000000, "\"+Inf\""⟩
  | .str "-Inf" => return ⟨Float.ofBits 0xfff0000000000000, "\"-Inf\""⟩
  | _ => throw s!"{what}: expected number or \"NaN\", \"+Inf\", \"-Inf\""

def field (o : JVal) (k : String) : D JVal :=
  match o.get? k with
  | some v => pure v
  | none => throw s!"missing field {k}"

def builtinDefault : SeriesConfig FVal where
  kind := .gauge
  min := ⟨Float.ofBits 0xfff0000000000000, ""⟩
  max := ⟨Float.ofBits 0x7ff0000000000000, ""⟩
  maxStep := ⟨Float.ofBits 0x7ff0000000000000, ""⟩
  expectedIntervalNs := 10000000000
  staleFactor := 3
  infrequentFactor := 2
  lagFloorNs := 2000000000
  lagFactor := 4
  futureToleranceNs := 1000000000
  budget := 100
  windowNs := 1000000000
  sampleKeep := 16
  warmup := 4
  coldFlags := 0
  coldValidUntilNs := Int64.minValue

/-- Override the fields named in `o`. -/
def applySeriesConfig (base : SeriesConfig FVal) (o : JVal) : D (SeriesConfig FVal) := do
  let mut c := base
  if let some v := o.get? "kind" then
    c := { c with kind := ← match v with
      | .str "gauge" => pure .gauge | .str "counter" => pure .counter
      | .str "delta" => pure .delta | _ => throw "kind: expected gauge, counter or delta" }
  if let some v := o.get? "min" then c := { c with min := ← toF64 "min" v }
  if let some v := o.get? "max" then c := { c with max := ← toF64 "max" v }
  if let some v := o.get? "max_step" then c := { c with maxStep := ← toF64 "max_step" v }
  if let some v := o.get? "expected_interval_ns" then
    c := { c with expectedIntervalNs := ← toI64 "expected_interval_ns" v }
  if let some v := o.get? "stale_factor" then
    c := { c with staleFactor := ← toNatBounded "stale_factor" U32_MAX v }
  if let some v := o.get? "infrequent_factor" then
    c := { c with infrequentFactor := ← toNatBounded "infrequent_factor" U32_MAX v }
  if let some v := o.get? "lag_floor_ns" then c := { c with lagFloorNs := ← toI64 "lag_floor_ns" v }
  if let some v := o.get? "lag_factor" then
    c := { c with lagFactor := ← toNatBounded "lag_factor" U32_MAX v }
  if let some v := o.get? "future_tolerance_ns" then
    c := { c with futureToleranceNs := ← toI64 "future_tolerance_ns" v }
  if let some v := o.get? "budget" then c := { c with budget := ← toNatBounded "budget" U32_MAX v }
  if let some v := o.get? "window_ns" then c := { c with windowNs := ← toI64 "window_ns" v }
  if let some v := o.get? "sample_keep" then
    c := { c with sampleKeep := ← toNatBounded "sample_keep" U32_MAX v }
  if let some v := o.get? "warmup" then c := { c with warmup := ← toNatBounded "warmup" U32_MAX v }
  if let some v := o.get? "cold_flags" then
    c := { c with coldFlags := (← toNatBounded "cold_flags" 65535 v).toUInt16 }
  if let some v := o.get? "cold_valid_until_ns" then
    c := { c with coldValidUntilNs := ← toI64 "cold_valid_until_ns" v }
  return c

def decodeConfig (o : JVal) : D (Config FVal) := do
  let version ← toNatBounded "threshold_version" 65535 (← field o "threshold_version")
  let maxSeries ← match o.get? "max_series" with
    | some v => toNatBounded "max_series" U64_MAX v | none => pure 1048576
  let globalBudget ← match o.get? "global_budget" with
    | some v => toNatBounded "global_budget" U32_MAX v | none => pure U32_MAX
  let coldEnabled ← match o.get? "cold_enabled" with
    | some (.bool b) => pure b | none => pure false | _ => throw "cold_enabled: expected bool"
  let dflt ← match o.get? "default" with
    | some d => applySeriesConfig builtinDefault d | none => pure builtinDefault
  let mut overrides : Std.HashMap UInt64 (SeriesConfig FVal) := {}
  match o.get? "series" with
  | some (.obj kvs) =>
    for (k, v) in kvs do
      let s ← toU64 "series key" (.str k)
      overrides := overrides.insert s (← applySeriesConfig dflt v)
  | some _ => throw "series: expected object"
  | none => pure ()
  let mut classes : Std.HashMap Nat (SeriesConfig FVal) := {}
  match o.get? "classes" with
  | some (.obj kvs) =>
    for (k, v) in kvs do
      let c ← toNatBounded "class key" U32_MAX (.num k)
      classes := classes.insert c (← applySeriesConfig dflt v)
  | some _ => throw "classes: expected object"
  | none => pure ()
  -- revision 7: template clusters, series id (decimal string key) to cluster id (u32)
  let mut clusters : Std.HashMap UInt64 Nat := {}
  match o.get? "clusters" with
  | some (.obj kvs) =>
    for (k, v) in kvs do
      let s ← toU64 "clusters key" (.str k)
      clusters := clusters.insert s (← toNatBounded "cluster id" U32_MAX v)
  | some _ => throw "clusters: expected object"
  | none => pure ()
  return { version, maxSeries, globalBudget, coldEnabled, default := dflt, overrides, classes,
           clusters }

def decodeEvent (o : JVal) : D (Event FVal) := do
  match o.get? "kind" with
  | some (.str "config") => return .config (← decodeConfig o)
  | some (.str "sample") =>
    return .sample {
      series := ← toU64 "series" (← field o "series")
      eventNs := ← toI64 "event_ns" (← field o "event_ns")
      arrivalNs := ← toI64 "arrival_ns" (← field o "arrival_ns")
      seq := ← match o.get? "seq" with | some v => toU64 "seq" v | none => pure 0
      value := ← toF64 "value" (← field o "value")
      startNs := ← match o.get? "start_ns" with | some v => toI64 "start_ns" v | none => pure 0
      cls := ← match o.get? "class" with
        | some v => toNatBounded "class" U32_MAX v | none => pure 0 }
  | some (.str "tick") => return .tick (← toI64 "now_ns" (← field o "now_ns"))
  | some (.str "flush") => return .flush
  | some (.str "retire") => return .retire (← toU64 "series" (← field o "series"))
  | _ => throw "unknown event kind"

/-! Fast path for sample lines written with the keys in the order of formats.md; any other
layout falls back to the general JSON reader. -/

private def patAt (b : ByteArray) (i : Nat) (p : ByteArray) : Option Nat :=
  if i + p.size ≤ b.size && b.extract i (i + p.size) == p then some (i + p.size) else none

private partial def natAt (b : ByteArray) (i : Nat) (acc : Nat) (n : Nat) : Option (Nat × Nat) :=
  if i < b.size && 48 ≤ b.get! i && b.get! i ≤ 57 then
    natAt b (i + 1) (acc * 10 + (b.get! i - 48).toNat) (n + 1)
  else if n == 0 then none else some (acc, i)

private def i64At (b : ByteArray) (i : Nat) : Option (Int64 × Nat) := do
  let neg := i < b.size && b.get! i == 45
  let (n, j) ← natAt b (if neg then i + 1 else i) 0 0
  let x : Int := if neg then -(n : Int) else n
  if x < I64_MIN || x > I64_MAX then none
  return (Int64.ofInt x, j)

private partial def numEndAt (b : ByteArray) (i : Nat) : Nat :=
  if i < b.size && (let c := b.get! i; (48 ≤ c && c ≤ 57) || c == 45 || c == 43 || c == 46 ||
      c == 101 || c == 69) then numEndAt b (i + 1) else i

private def P_HEAD : ByteArray := "{\"kind\":\"sample\",\"series\":\"".toUTF8
private def P_EV : ByteArray := "\",\"event_ns\":".toUTF8
private def P_ARR : ByteArray := ",\"arrival_ns\":".toUTF8
private def P_SEQ : ByteArray := ",\"seq\":\"".toUTF8
private def P_VAL : ByteArray := "\",\"value\":".toUTF8

def fastSample (line : String) : Option (Event FVal) := do
  let b := line.toUTF8
  let i ← patAt b 0 P_HEAD
  let (series, i) ← natAt b i 0 0
  if series > U64_MAX then none
  let i ← patAt b i P_EV
  let (ev, i) ← i64At b i
  let i ← patAt b i P_ARR
  let (arr, i) ← i64At b i
  let i ← patAt b i P_SEQ
  let (seq, i) ← natAt b i 0 0
  if seq > U64_MAX then none
  let i ← patAt b i P_VAL
  let (value, i) ← if i < b.size && b.get! i == 34 then
      match patAt b i "\"NaN\"".toUTF8, patAt b i "\"+Inf\"".toUTF8, patAt b i "\"-Inf\"".toUTF8 with
      | some j, _, _ => some ((⟨Float.ofBits 0x7ff8000000000000, "\"NaN\""⟩ : FVal), j)
      | _, some j, _ => some (⟨Float.ofBits 0x7ff0000000000000, "\"+Inf\""⟩, j)
      | _, _, some j => some (⟨Float.ofBits 0xfff0000000000000, "\"-Inf\""⟩, j)
      | _, _, _ => none
    else
      let j := numEndAt b i
      let t := String.fromUTF8! (b.extract i j)
      let f ← Decimal.parseFloat? t
      some (⟨f, t⟩, j)
  let i ← patAt b i "}".toUTF8
  -- only trailing whitespace may follow
  if (List.range (b.size - i)).all (fun k => let c := b.get! (i + k); c == 32 || c == 10 ||
      c == 13 || c == 9) then
    return .sample { series := series.toUInt64, eventNs := ev, arrivalNs := arr,
                     seq := seq.toUInt64, value }
  else none

def decodeLine (line : String) : D (Event FVal) := do
  match fastSample line with
  | some e => return e
  | none => decodeEvent (← Json.parse line)

/-! ## Output -/

def fmtFloat (v : Float) : String :=
  if v.isNaN then "\"NaN\""
  else if v.isInf then (if (v.toBits >>> 63) == 1 then "\"-Inf\"" else "\"+Inf\"")
  else Decimal.formatFinite v

def fmtVerdict (v : Verdict) : String :=
  "{\"confidence\":" ++ toString v.confidence ++
  ",\"action\":\"" ++ v.action.name ++
  "\",\"flags\":" ++ toString v.flags.toNat ++
  ",\"suppressed\":" ++ toString (satU32 v.suppressed) ++
  ",\"lag_ms\":" ++ toString v.lagMs ++
  ",\"format_version\":1,\"rung\":\"" ++ v.rung.name ++
  "\",\"threshold_version\":" ++ toString v.thresholdVersion ++ "}"

def fmtSketch (s : Sketch) : String :=
  let bins := s.bins.toList.map (fun (i, c) => "[" ++ toString i ++ "," ++ toString c ++ "]")
  "{\"zero\":" ++ toString s.zero ++ ",\"negative\":" ++ toString s.negative ++
  ",\"nonfinite\":" ++ toString s.nonfinite ++ ",\"bins\":[" ++ ",".intercalate bins ++ "]}"

/-- Echo the input text when there is one (it parses to the same bits), else format. -/
def fmtF64 (v : FVal) : String := if v.text.isEmpty then fmtFloat v.f else v.text

def encodeRecord (r : Record FVal) : String :=
  let v := fmtVerdict r.verdict
  match r.body with
  | .sample s _ =>
    "{\"kind\":\"sample\",\"series\":\"" ++ toString s.series ++ "\",\"event_ns\":" ++
    toString s.eventNs ++ ",\"arrival_ns\":" ++ toString s.arrivalNs ++ ",\"seq\":\"" ++
    toString s.seq ++ "\",\"value\":" ++ fmtF64 s.value ++ ",\"verdict\":" ++ v ++ "}"
  | .run x =>
    "{\"kind\":\"run\",\"series\":\"" ++ toString x.series ++ "\",\"value\":" ++
    fmtF64 x.value ++ ",\"count\":" ++ toString x.count ++ ",\"first_ns\":" ++
    toString x.firstNs ++ ",\"last_ns\":" ++ toString x.lastNs ++ ",\"verdict\":" ++ v ++ "}"
  | .summary x =>
    "{\"kind\":\"summary\",\"series\":\"" ++ toString x.series ++ "\",\"count\":" ++
    toString x.count ++ ",\"sum\":" ++ fmtF64 x.sum ++ ",\"min\":" ++ fmtF64 x.min ++
    ",\"max\":" ++ fmtF64 x.max ++ ",\"last\":" ++ fmtF64 x.last ++ ",\"first_ns\":" ++
    toString x.firstNs ++ ",\"last_ns\":" ++ toString x.lastNs ++ ",\"sketch\":" ++
    fmtSketch x.sketch ++ ",\"verdict\":" ++ v ++ "}"
  | .missing s d =>
    "{\"kind\":\"missing\",\"series\":\"" ++ toString s ++ "\",\"deadline_ns\":" ++
    toString d ++ ",\"verdict\":" ++ v ++ "}"

end Plausibility.Codec
