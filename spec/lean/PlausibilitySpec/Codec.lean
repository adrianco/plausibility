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
  let (neg, ds) := if t.startsWith "-" then (true, t.drop 1) else (false, t)
  if ds.isEmpty || !ds.all Char.isDigit then throw s!"{what}: expected integer, got {t}"
  let n := ds.foldl (fun a c => a * 10 + (c.toNat - 48)) 0
  return if neg then -(n : Int) else n

def toI64 (what : String) (v : JVal) : D Int := do
  let x ← toInt what v
  if x < I64_MIN || x > I64_MAX then throw s!"{what}: out of i64 range"
  return x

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

def toF64 (what : String) (v : JVal) : D Float := do
  match v with
  | .num t => match Decimal.parseFloat? t with
    | some f => return f
    | none => throw s!"{what}: bad number {t}"
  | .str "NaN" => return Float.ofBits 0x7ff8000000000000
  | .str "+Inf" => return Float.ofBits 0x7ff0000000000000
  | .str "-Inf" => return Float.ofBits 0xfff0000000000000
  | _ => throw s!"{what}: expected number or \"NaN\", \"+Inf\", \"-Inf\""

def field (o : JVal) (k : String) : D JVal :=
  match o.get? k with
  | some v => pure v
  | none => throw s!"missing field {k}"

def builtinDefault : SeriesConfig Float where
  kind := .gauge
  min := Float.ofBits 0xfff0000000000000
  max := Float.ofBits 0x7ff0000000000000
  maxStep := Float.ofBits 0x7ff0000000000000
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
  coldValidUntilNs := I64_MIN

/-- Override the fields named in `o`. -/
def applySeriesConfig (base : SeriesConfig Float) (o : JVal) : D (SeriesConfig Float) := do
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
  -- Validation (README ambiguity A13): floor division needs window_ns > 0, and
  -- `sample_counter mod sample_keep` needs sample_keep > 0.
  if c.windowNs ≤ 0 then throw "window_ns must be > 0"
  if c.sampleKeep == 0 then throw "sample_keep must be > 0"
  return c

def decodeConfig (o : JVal) : D (Config Float) := do
  let version ← toNatBounded "threshold_version" 65535 (← field o "threshold_version")
  let maxSeries ← match o.get? "max_series" with
    | some v => toNatBounded "max_series" U64_MAX v | none => pure 1048576
  let globalBudget ← match o.get? "global_budget" with
    | some v => toNatBounded "global_budget" U32_MAX v | none => pure U32_MAX
  let coldEnabled ← match o.get? "cold_enabled" with
    | some (.bool b) => pure b | none => pure false | _ => throw "cold_enabled: expected bool"
  let dflt ← match o.get? "default" with
    | some d => applySeriesConfig builtinDefault d | none => pure builtinDefault
  let mut overrides : Std.HashMap UInt64 (SeriesConfig Float) := {}
  match o.get? "series" with
  | some (.obj kvs) =>
    for (k, v) in kvs do
      let s ← toU64 "series key" (.str k)
      overrides := overrides.insert s (← applySeriesConfig dflt v)
  | some _ => throw "series: expected object"
  | none => pure ()
  return { version, maxSeries, globalBudget, coldEnabled, default := dflt, overrides }

def decodeEvent (o : JVal) : D (Event Float) := do
  match o.get? "kind" with
  | some (.str "config") => return .config (← decodeConfig o)
  | some (.str "sample") =>
    return .sample {
      series := ← toU64 "series" (← field o "series")
      eventNs := ← toI64 "event_ns" (← field o "event_ns")
      arrivalNs := ← toI64 "arrival_ns" (← field o "arrival_ns")
      seq := ← match o.get? "seq" with | some v => toU64 "seq" v | none => pure 0
      value := ← toF64 "value" (← field o "value") }
  | some (.str "tick") => return .tick (← toI64 "now_ns" (← field o "now_ns"))
  | some (.str "flush") => return .flush
  | _ => throw "unknown event kind"

def decodeLine (line : String) : D (Event Float) := do
  decodeEvent (← Json.parse line)

/-! ## Output -/

def fmtF64 (v : Float) : String :=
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

def encodeRecord (r : Record Float) : String :=
  let v := fmtVerdict r.verdict
  match r.body with
  | .sample s =>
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
