//! Field encodings required by `docs/spec/formats.md`:
//!
//! - u64 identifiers (`series`, `seq`) are decimal strings;
//! - f64 values are JSON numbers in shortest round-trip form, or the strings
//!   `"NaN"`, `"+Inf"`, `"-Inf"`; negative zero is `-0.0`.
//!
//! Readers are lenient where it costs nothing: a u64 may also be given as a
//! JSON number, and `"Infinity"`, `"inf"` style spellings are not accepted
//! (only the three normative strings).

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A series identifier: u64, encoded as a decimal string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SeriesId(pub u64);

impl fmt::Display for SeriesId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<u64> for SeriesId {
    fn from(v: u64) -> Self {
        SeriesId(v)
    }
}

impl Serialize for SeriesId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        u64_str::serialize(&self.0, s)
    }
}

impl<'de> Deserialize<'de> for SeriesId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        u64_str::deserialize(d).map(SeriesId)
    }
}

/// `#[serde(with = "u64_str")]`: u64 as a decimal string.
pub mod u64_str {
    use super::*;

    pub fn serialize<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
        let mut buf = itoa_buf(*v);
        s.serialize_str(buf.as_str_mut())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        d.deserialize_any(U64Visitor)
    }

    struct U64Visitor;

    impl Visitor<'_> for U64Visitor {
        type Value = u64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a u64 as a decimal string")
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<u64, E> {
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(E::custom(format!("invalid u64 string {v:?}")));
            }
            v.parse::<u64>()
                .map_err(|_| E::custom(format!("u64 out of range {v:?}")))
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<u64, E> {
            u64::try_from(v).map_err(|_| E::custom("negative u64"))
        }
    }

    pub(crate) struct Buf {
        bytes: [u8; 20],
        start: usize,
    }

    impl Buf {
        pub(crate) fn as_str_mut(&mut self) -> &str {
            // Only ASCII digits are ever written.
            std::str::from_utf8(&self.bytes[self.start..]).unwrap_or("0")
        }
    }

    pub(crate) fn itoa_buf(mut v: u64) -> Buf {
        let mut bytes = [0u8; 20];
        let mut i = 20;
        loop {
            i -= 1;
            bytes[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        Buf { bytes, start: i }
    }
}

/// `#[serde(with = "f64_enc")]`: f64 as shortest round-trip number or special string.
pub mod f64_enc {
    use super::*;

    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_nan() {
            s.serialize_str("NaN")
        } else if v.is_infinite() {
            s.serialize_str(if *v > 0.0 { "+Inf" } else { "-Inf" })
        } else {
            // serde_json formats finite f64 with ryu: shortest round-trip,
            // always with a `.0` or exponent, and `-0.0` for negative zero.
            s.serialize_f64(*v)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        d.deserialize_any(F64Visitor)
    }

    pub(crate) struct F64Visitor;

    impl Visitor<'_> for F64Visitor {
        type Value = f64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a number or one of \"NaN\", \"+Inf\", \"-Inf\"")
        }
        fn visit_f64<E: de::Error>(self, v: f64) -> Result<f64, E> {
            Ok(v)
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<f64, E> {
            Ok(v as f64)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<f64, E> {
            Ok(v as f64)
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<f64, E> {
            match v {
                "NaN" => Ok(f64::NAN),
                "+Inf" => Ok(f64::INFINITY),
                "-Inf" => Ok(f64::NEG_INFINITY),
                _ => Err(E::custom(format!("invalid f64 string {v:?}"))),
            }
        }
    }
}

/// `#[serde(with = "opt_f64_enc")]` for optional f64 fields (absent when `None`).
pub mod opt_f64_enc {
    use super::*;

    pub fn serialize<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(x) => f64_enc::serialize(x, s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        d.deserialize_any(f64_enc::F64Visitor).map(Some)
    }
}

/// Format an f64 the way the corpus writes it, for diagnostics.
pub fn format_f64(v: f64) -> String {
    if v.is_nan() {
        "\"NaN\"".into()
    } else if v.is_infinite() {
        if v > 0.0 {
            "\"+Inf\"".into()
        } else {
            "\"-Inf\"".into()
        }
    } else {
        serde_json::to_string(&v).unwrap_or_default()
    }
}

/// Bit-pattern equality with all NaNs equal, as conformance requires.
pub fn f64_bits_eq(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a.to_bits() == b.to_bits()
}
