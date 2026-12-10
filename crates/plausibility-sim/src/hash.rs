//! Stable series identifiers: 64-bit FNV-1a over the metric name and its
//! identifying attributes, sorted by key.

pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// Series id for `name{k1=v1,k2=v2}` with attributes sorted by key.
/// The canonical byte string is `name` followed by `\x1fkey=value` for each attribute.
pub fn series_id(name: &str, attrs: &[(&str, &str)]) -> u64 {
    let mut a: Vec<&(&str, &str)> = attrs.iter().collect();
    a.sort();
    let mut s = String::from(name);
    for (k, v) in a {
        s.push('\x1f');
        s.push_str(k);
        s.push('=');
        s.push_str(v);
    }
    fnv1a64(s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_reference() {
        assert_eq!(fnv1a64(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a64(b"a"), 0xaf63dc4c8601ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x85944171f73967e8);
    }

    #[test]
    fn attribute_order_irrelevant() {
        assert_eq!(
            series_id("x", &[("zone", "a"), ("b", "c")]),
            series_id("x", &[("b", "c"), ("zone", "a")])
        );
        assert_ne!(
            series_id("x", &[("zone", "a")]),
            series_id("x", &[("zone", "b")])
        );
    }
}
