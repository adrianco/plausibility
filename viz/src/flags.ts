// Verdict vocabulary (docs/spec/hot-path.md section 8) and the confidence colour scale.

export const FLAGS = [
  { bit: 0, name: "MISSING", short: "MISS", hazard: "missing", penalty: 128 },
  { bit: 1, name: "ZEROED", short: "ZERO", hazard: "zeroed", penalty: 160 },
  { bit: 2, name: "OVERFLOW", short: "OVFL", hazard: "overflow", penalty: 160 },
  { bit: 3, name: "CORRUPT", short: "CORR", hazard: "corrupt", penalty: 200 },
  { bit: 4, name: "OUT_OF_ORDER", short: "OOO", hazard: "out_of_order", penalty: 96 },
  { bit: 5, name: "TOO_RAPID", short: "RAPID", hazard: "too_rapid", penalty: 16 },
  { bit: 6, name: "INFREQUENT", short: "INFQ", hazard: "infrequent", penalty: 48 },
  { bit: 7, name: "DELAYED", short: "DELAY", hazard: "delayed", penalty: 64 },
  { bit: 8, name: "COORDINATION", short: "COORD", hazard: "coordination", penalty: 96 },
  { bit: 9, name: "DEGRADATION", short: "DEGR", hazard: "degradation", penalty: 64 },
  { bit: 10, name: "UNCHECKED", short: "UNCHK", hazard: "", penalty: 32 },
  { bit: 11, name: "SUMMARISED", short: "SUMM", hazard: "", penalty: 0 },
] as const;

export const HAZARD_MASK = 0x03ff;
export const UNCHECKED = 1 << 10;
export const SUMMARISED = 1 << 11;

export function flagBit(hazard: string): number | null {
  const f = FLAGS.find((f) => f.hazard === hazard);
  return f ? 1 << f.bit : null;
}

export function flagList(flags: number, short = false): string[] {
  return FLAGS.filter((f) => flags & (1 << f.bit)).map((f) => (short ? f.short : f.name));
}

export const ACTIONS = ["pass", "annotate", "dedup", "summarise", "sample", "missing"];
export const RUNGS = ["pass", "dedup", "summarise", "sample"];
/** Text glyph per rung so the rung never depends on colour alone. */
export const RUNG_GLYPH = ["▁", "▃", "▅", "▇"];
export const KINDS = ["sample", "run", "summary", "missing"];

/** Bits the cold path may set (hot-path.md section 8): ZEROED, CORRUPT, COORDINATION, DEGRADATION. */
export const COLD_MASK = (1 << 1) | (1 << 3) | (1 << 8) | (1 << 9);
/** Of those, the bits only the cold path sets; CORRUPT is set by both paths. */
export const COLD_ONLY = (1 << 1) | (1 << 8) | (1 << 9);

/** Which path can set each flag bit: "hot", "cold" or "hot+cold". */
export function flagPath(bit: number): string {
  const m = 1 << bit;
  return COLD_ONLY & m ? "cold" : COLD_MASK & m ? "hot+cold" : "hot";
}

/** Control-hazard flag bits of `control.jsonl` (docs/spec/control-filter.md), indexed by bit. */
export const CONTROL_HAZARDS = [
  "not_provided", "unsafe_action", "action_too_early", "action_too_late", "wrong_sequence",
  "stopped_too_soon", "applied_too_long", "conflicting_action", "control_coordination", "control_degradation",
] as const;

/** Model-hazard flag bits of `model.jsonl` (`model_flags::NAMES` in plausibility-corpus), indexed by bit. */
export const MODEL_HAZARDS = [
  "model_mismatch", "model_missing_inputs", "model_missing_updates", "model_updates_too_rapid",
  "model_updates_infrequent", "model_updates_delayed", "model_coordination", "model_degradation",
] as const;

/** Model-path scenario hazards in the truth that predate the flags, and the flag each is scored against. */
export const MODEL_SCENARIO_HAZARDS: Record<string, string> = { wrong_bottleneck: "model_mismatch", stale_runbook: "model_missing_updates" };

/** Model flag bit for a truth hazard (`model_flags::for_hazard`), or null. */
export function modelFlagFor(h: string): number | null {
  const b = MODEL_HAZARDS.indexOf((Object.hasOwn(MODEL_SCENARIO_HAZARDS, h) ? MODEL_SCENARIO_HAZARDS[h] : h) as never);
  return b >= 0 ? 1 << b : null;
}

export function modelFlagList(flags: number): string[] {
  return MODEL_HAZARDS.filter((_, b) => flags & (1 << b));
}

export function hazardPath(h: string): string {
  if (h === "zeroed" || h === "coordination" || h === "degradation") return "cold";
  if ((CONTROL_HAZARDS as readonly string[]).includes(h)) return "control";
  if (Object.hasOwn(MODEL_SCENARIO_HAZARDS, h) || (MODEL_HAZARDS as readonly string[]).includes(h)) return "model";
  return "hot";
}

export function controlFlagList(flags: number): string[] {
  return CONTROL_HAZARDS.filter((_, b) => flags & (1 << b));
}

/** Text glyph per control decision so the decision never depends on colour alone. */
export const DECISION_GLYPH: Record<string, string> = { allow: "✓", hold: "‖", deny: "✕" };

// ---- Confidence scale: diverging red (0) -> neutral grey (128) -> blue (255),
// interpolated in OKLab. Red/blue poles stay distinguishable under the common
// colour-vision deficiencies; confidence is also always given as a number.

type Lab = [number, number, number];
function srgbToLin(c: number): number { c /= 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; }
function linToSrgb(c: number): number { const v = c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055; return Math.round(Math.min(1, Math.max(0, v)) * 255); }
function hexToLab(hex: string): Lab {
  const n = parseInt(hex.slice(1), 16);
  const r = srgbToLin((n >> 16) & 255), g = srgbToLin((n >> 8) & 255), b = srgbToLin(n & 255);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
}
function labToHex([L, a, b]: Lab): string {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const r = linToSrgb(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s);
  const g = linToSrgb(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s);
  const bb = linToSrgb(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s);
  return "#" + ((1 << 24) | (r << 16) | (g << 8) | bb).toString(16).slice(1);
}

const STOPS = {
  light: ["#d03b3b", "#b4b2ab", "#2a78d6"].map(hexToLab),
  dark: ["#e66767", "#6f6e69", "#3987e5"].map(hexToLab),
};
const cache: Record<string, string[]> = {};

export function isDark(): boolean {
  const t = document.documentElement.dataset.theme;
  if (t === "dark") return true;
  if (t === "light") return false;
  return window.matchMedia?.("(prefers-color-scheme: dark)").matches ?? false;
}

/** Colour for confidence 0..255 in the current theme. */
export function confColor(conf: number): string {
  const mode = isDark() ? "dark" : "light";
  let tab = cache[mode];
  if (!tab) {
    const [lo, mid, hi] = STOPS[mode];
    tab = [];
    for (let i = 0; i < 256; i++) {
      const [p, q, f] = i < 128 ? [lo, mid, i / 128] : [mid, hi, (i - 128) / 127];
      tab.push(labToHex([p[0] + (q[0] - p[0]) * f, p[1] + (q[1] - p[1]) * f, p[2] + (q[2] - p[2]) * f]));
    }
    cache[mode] = tab;
  }
  return tab[Math.max(0, Math.min(255, Math.round(conf)))];
}

export function cssVar(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

export function fmtTime(ns: number): string {
  if (!isFinite(ns)) return "–";
  const s = Math.max(0, ns) / 1e9;
  const m = Math.floor(s / 60);
  const sec = s - m * 60;
  return `${m}:${sec < 10 ? "0" : ""}${sec.toFixed(sec < 100 && s < 600 ? 1 : 0)}`;
}

export function fmtNum(n: number): string {
  if (!isFinite(n)) return String(n);
  const a = Math.abs(n);
  if (a >= 1e9) return (n / 1e9).toFixed(2) + "G";
  if (a >= 1e6) return (n / 1e6).toFixed(2) + "M";
  if (a >= 1e4) return (n / 1e3).toFixed(1) + "k";
  if (a >= 100 || Number.isInteger(n)) return n.toFixed(0);
  return n.toPrecision(3);
}

/** Duration in µs, without unit: 0.040, 0.123, 9.42, 122. */
export function fmtUs(ns: number): string {
  const us = ns / 1e3;
  if (us >= 100) return us.toFixed(0);
  if (us >= 1) return us.toPrecision(3);
  return us.toFixed(3);
}

export function fmtNs(ns: number): string {
  if (ns < 1e3) return `${ns.toFixed(0)} ns`;
  if (ns < 1e6) return `${(ns / 1e3).toFixed(ns < 1e4 ? 1 : 0)} µs`;
  return `${(ns / 1e6).toFixed(1)} ms`;
}
