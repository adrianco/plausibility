//! Cron schedules for time-varying blast radius (contract schema version 2,
//! Karpenter disruption budgets with `schedule` and `duration`).
//!
//! Five fields (minute, hour, day of month, month, day of week) with `*`,
//! lists, ranges, steps and English names (`mon-fri`, `jan`), or a macro:
//! `@yearly`, `@annually`, `@monthly`, `@weekly`, `@daily`, `@midnight`,
//! `@hourly`. Times are UTC, as Karpenter evaluates them. As in standard
//! cron, when both day fields are restricted a day matching either counts.

const MINUTE_NS: i64 = 60_000_000_000;
const DAY_MIN: i64 = 1440;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minute: u64,
    hour: u32,
    dom: u32,
    month: u16,
    dow: u8,
    dom_any: bool,
    dow_any: bool,
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn value(s: &str, names: &[&str], base: u32) -> Result<u32, String> {
    let l = s.to_ascii_lowercase();
    if let Some(i) = names.iter().position(|n| *n == l) {
        return Ok(i as u32 + base);
    }
    s.parse::<u32>().map_err(|_| format!("bad value {s:?}"))
}

/// Bits `lo..=hi` set by one field.
fn field(s: &str, lo: u32, hi: u32, names: &[&str], base: u32) -> Result<(u64, bool), String> {
    let mut bits = 0u64;
    let any = s == "*" || s == "?";
    for part in s.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, st)) => (
                r,
                st.parse::<u32>()
                    .ok()
                    .filter(|&x| x > 0)
                    .ok_or_else(|| format!("bad step in {part:?}"))?,
            ),
            None => (part, 1),
        };
        let (a, b) = if range == "*" || range == "?" {
            (lo, hi)
        } else if let Some((x, y)) = range.split_once('-') {
            (value(x, names, base)?, value(y, names, base)?)
        } else {
            let x = value(range, names, base)?;
            // `5/15` means from 5 to the end, every 15.
            (x, if step > 1 { hi } else { x })
        };
        if a < lo || b > hi || a > b {
            return Err(format!("{part:?} out of range {lo}-{hi}"));
        }
        let mut v = a;
        while v <= b {
            bits |= 1 << v;
            v += step;
        }
    }
    Ok((bits, any))
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Cron, String> {
        let expr = match expr.trim() {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            e => e,
        };
        let f: Vec<&str> = expr.split_whitespace().collect();
        if f.len() != 5 {
            return Err(format!("{expr:?}: want 5 fields, got {}", f.len()));
        }
        let (minute, _) = field(f[0], 0, 59, &[], 0)?;
        let (hour, _) = field(f[1], 0, 23, &[], 0)?;
        let (dom, dom_any) = field(f[2], 1, 31, &[], 0)?;
        let (month, _) = field(f[3], 1, 12, &MONTHS, 1)?;
        // Day of week 0-7, where 7 is Sunday too.
        let (mut dow, dow_any) = field(f[4], 0, 7, &DAYS, 0)?;
        if dow & (1 << 7) != 0 {
            dow = (dow | 1) & 0x7f;
        }
        Ok(Cron {
            minute,
            hour: hour as u32,
            dom: dom as u32,
            month: month as u16,
            dow: dow as u8,
            dom_any,
            dow_any,
        })
    }

    /// Whether the schedule fires at the minute starting `minutes` after
    /// 1970-01-01T00:00Z.
    pub fn matches_minute(&self, minutes: i64) -> bool {
        let day = minutes.div_euclid(DAY_MIN);
        let mod_min = minutes.rem_euclid(DAY_MIN);
        let (h, m) = (mod_min / 60, mod_min % 60);
        if self.minute & (1 << m) == 0 || self.hour & (1 << h) == 0 {
            return false;
        }
        let (_, month, dom) = civil_from_days(day);
        if self.month & (1 << month) == 0 {
            return false;
        }
        // 1970-01-01 was a Thursday.
        let dow = (day + 4).rem_euclid(7);
        let dom_ok = self.dom & (1 << dom) != 0;
        let dow_ok = self.dow & (1 << dow) != 0;
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (false, true) => dom_ok,
            (true, false) => dow_ok,
            (false, false) => dom_ok || dow_ok,
        }
    }

    /// Whether a window of `duration_ns` opened by a firing is in force at
    /// `wall_ns`: some firing at `s` with `s <= wall_ns < s + duration_ns`.
    /// Looks back at most 31 days.
    pub fn in_force(&self, wall_ns: i64, duration_ns: i64) -> bool {
        let now_min = wall_ns.div_euclid(MINUTE_NS);
        let back = (duration_ns.saturating_sub(1))
            .div_euclid(MINUTE_NS)
            .min(31 * DAY_MIN);
        // A firing at minute s covers [s, s + duration): it is in force at
        // now when now - s < duration, so s >= now - (duration - 1 ns).
        let earliest = (wall_ns - duration_ns + 1)
            .div_euclid(MINUTE_NS)
            .max(now_min - back);
        (earliest..=now_min)
            .any(|m| self.matches_minute(m) && wall_ns < m * MINUTE_NS + duration_ns)
    }
}

/// (year, month 1-12, day 1-31) of a day count since 1970-01-01
/// (Howard Hinnant's civil_from_days).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::parse_date_days;

    fn at(date: &str, h: i64, m: i64) -> i64 {
        (parse_date_days(date).unwrap() * DAY_MIN + h * 60 + m) * MINUTE_NS
    }

    #[test]
    fn civil_round_trip() {
        for d in [-1, 0, 59, 365, 20_797, 30_000] {
            let (y, m, dd) = civil_from_days(d);
            let s = format!("{y:04}-{m:02}-{dd:02}");
            assert_eq!(parse_date_days(&s), Some(d), "{s}");
        }
    }

    #[test]
    fn weekday_business_hours() {
        let c = Cron::parse("0 9 * * mon-fri").unwrap();
        let eight_h = 8 * 3600 * 1_000_000_000;
        // 2026-12-14 is a Monday.
        assert!(c.in_force(at("2026-12-14", 9, 0), eight_h));
        assert!(c.in_force(at("2026-12-14", 16, 59), eight_h));
        assert!(!c.in_force(at("2026-12-14", 17, 0), eight_h));
        assert!(!c.in_force(at("2026-12-14", 8, 59), eight_h));
        // Saturday 2026-12-19.
        assert!(!c.in_force(at("2026-12-19", 10, 0), eight_h));
    }

    #[test]
    fn fields_and_macros() {
        let c = Cron::parse("*/15 0-6,22 1 jan,JUL *").unwrap();
        assert!(c.matches_minute(at("2027-01-01", 22, 45) / MINUTE_NS));
        assert!(!c.matches_minute(at("2027-01-01", 22, 44) / MINUTE_NS));
        assert!(!c.matches_minute(at("2027-02-01", 0, 0) / MINUTE_NS));
        let d = Cron::parse("@daily").unwrap();
        assert!(d.matches_minute(at("2026-12-20", 0, 0) / MINUTE_NS));
        // Day of month OR day of week when both are restricted.
        let e = Cron::parse("0 0 13 * fri").unwrap();
        assert!(e.matches_minute(at("2026-12-13", 0, 0) / MINUTE_NS)); // a Sunday the 13th
        assert!(e.matches_minute(at("2026-12-18", 0, 0) / MINUTE_NS)); // a Friday
        assert!(
            Cron::parse("0 0 * * 7")
                .unwrap()
                .matches_minute(at("2026-12-20", 0, 0) / MINUTE_NS)
        );
        for bad in [
            "",
            "* * * *",
            "60 * * * *",
            "* * * 13 *",
            "*/0 * * * *",
            "5-1 * * * *",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad:?}");
        }
    }
}
