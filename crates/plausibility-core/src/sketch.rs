//! Log-bucket summary sketch indexed from the f64 bit pattern (hot-path.md 7.4).

/// Maximum number of bins.
pub const MAX_BINS: usize = 64;

/// Fixed-size histogram: up to 64 `(index, count)` bins sorted by index, plus
/// counters for zero, negative and non-finite values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Sketch {
    pub zero: u32,
    pub negative: u32,
    pub nonfinite: u32,
    len: u8,
    index: [u16; MAX_BINS],
    count: [u32; MAX_BINS],
}

impl Default for Sketch {
    fn default() -> Self {
        Sketch::new()
    }
}

/// Bin index of a finite `v > 0`: `e * 32 + m` from exponent and top 5 mantissa bits.
#[inline]
pub fn bin_index(v: f64) -> u16 {
    let b = v.to_bits();
    let e = (b >> 52) & 0x7ff;
    let m = (b >> 47) & 0x1f;
    (e * 32 + m) as u16
}

impl Sketch {
    pub const fn new() -> Self {
        Sketch {
            zero: 0,
            negative: 0,
            nonfinite: 0,
            len: 0,
            index: [0; MAX_BINS],
            count: [0; MAX_BINS],
        }
    }

    /// Number of bins in use.
    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bins as `(index, count)`, sorted by index.
    pub fn bins(&self) -> impl Iterator<Item = (u16, u32)> + '_ {
        let n = self.len();
        self.index[..n]
            .iter()
            .copied()
            .zip(self.count[..n].iter().copied())
    }

    /// Construct from parts (for decoders); bins must be sorted, unique, at most 64.
    pub fn from_parts(
        zero: u32,
        negative: u32,
        nonfinite: u32,
        bins: &[(u16, u32)],
    ) -> Option<Sketch> {
        if bins.len() > MAX_BINS || bins.windows(2).any(|w| w[0].0 >= w[1].0) {
            return None;
        }
        let mut s = Sketch {
            zero,
            negative,
            nonfinite,
            ..Sketch::new()
        };
        for (i, (ix, c)) in bins.iter().enumerate() {
            s.index[i] = *ix;
            s.count[i] = *c;
        }
        s.len = bins.len() as u8;
        Some(s)
    }

    /// Structural invariant: at most 64 bins, indices strictly increasing.
    pub fn is_valid(&self) -> bool {
        let n = self.len();
        if n > MAX_BINS {
            return false;
        }
        let mut i = 1;
        while i < n {
            if self.index[i - 1] >= self.index[i] {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Insert one value.
    pub fn insert(&mut self, v: f64) {
        if !v.is_finite() {
            self.nonfinite = self.nonfinite.saturating_add(1);
            return;
        }
        if v == 0.0 {
            self.zero = self.zero.saturating_add(1);
            return;
        }
        if v < 0.0 {
            self.negative = self.negative.saturating_add(1);
            return;
        }
        let ix = bin_index(v);
        let n = self.len();
        // Binary search over the sorted prefix.
        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.index[mid] < ix {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let pos = lo;
        if pos < n && self.index[pos] == ix {
            self.count[pos] = self.count[pos].saturating_add(1);
            return;
        }
        if n < MAX_BINS {
            let mut i = n;
            while i > pos {
                self.index[i] = self.index[i - 1];
                self.count[i] = self.count[i - 1];
                i -= 1;
            }
            self.index[pos] = ix;
            self.count[pos] = 1;
            self.len += 1;
            return;
        }
        // 65 bins would result: merge the two lowest bins into the lower index.
        if pos == 0 {
            // The new bin is the lowest; it merges with old bin 0 at the new index.
            self.index[0] = ix;
            self.count[0] = self.count[0].saturating_add(1);
        } else if pos == 1 {
            // Lowest two are old bin 0 and the new bin.
            self.count[0] = self.count[0].saturating_add(1);
        } else {
            // Lowest two are old bins 0 and 1; the new bin lands at pos - 1.
            self.count[0] = self.count[0].saturating_add(self.count[1]);
            let mut i = 1;
            while i < pos - 1 {
                self.index[i] = self.index[i + 1];
                self.count[i] = self.count[i + 1];
                i += 1;
            }
            self.index[pos - 1] = ix;
            self.count[pos - 1] = 1;
        }
    }

    /// Total number of values inserted (saturating).
    pub fn total(&self) -> u64 {
        let mut t = self.zero as u64 + self.negative as u64 + self.nonfinite as u64;
        for (_, c) in self.bins() {
            t += c as u64;
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies() {
        let mut s = Sketch::new();
        for v in [
            0.0,
            -0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1.0,
            1.0,
            2.0,
        ] {
            s.insert(v);
        }
        assert_eq!((s.zero, s.negative, s.nonfinite), (2, 1, 3));
        let b: std::vec::Vec<_> = s.bins().collect();
        assert_eq!(b, std::vec![(1023 * 32, 2), (1024 * 32, 1)]);
        assert_eq!(s.total(), 9);
    }

    #[test]
    fn bin_index_uses_top_mantissa_bits() {
        assert_eq!(bin_index(1.0), 1023 * 32);
        assert_eq!(bin_index(1.5), 1023 * 32 + 16);
        assert_eq!(bin_index(f64::MAX), 2046 * 32 + 31);
        assert_eq!(bin_index(f64::from_bits(1)), 0); // smallest subnormal
    }

    fn val(e: u64, m: u64) -> f64 {
        f64::from_bits((e << 52) | (m << 47))
    }

    #[test]
    fn collapses_low_bins_at_65() {
        let mut s = Sketch::new();
        // 64 distinct bins at exponents 1000..1064, m = 0.
        for k in 0..64u64 {
            s.insert(val(1000 + k, 0));
        }
        assert_eq!(s.len(), 64);
        // New highest bin: the two lowest (1000, 1001) merge into 1000.
        s.insert(val(2000, 0));
        assert_eq!(s.len(), 64);
        let b: std::vec::Vec<_> = s.bins().collect();
        assert_eq!(b[0], (1000 * 32, 2));
        assert_eq!(b[1], (1002 * 32, 1));
        assert_eq!(b[63], (2000 * 32, 1));
        assert_eq!(s.total(), 65);
        // New lowest bin: merges with the old lowest at the new (lower) index.
        s.insert(val(10, 0));
        let b: std::vec::Vec<_> = s.bins().collect();
        assert_eq!(b[0], (10 * 32, 3));
        assert_eq!(b[1], (1002 * 32, 1));
        assert_eq!(s.total(), 66);
        // New bin between bin 0 and bin 1: merges into bin 0.
        s.insert(val(500, 0));
        let b: std::vec::Vec<_> = s.bins().collect();
        assert_eq!(b[0], (10 * 32, 4));
        assert_eq!(b.len(), 64);
        assert!(b.windows(2).all(|w| w[0].0 < w[1].0));
        // New bin in the middle.
        s.insert(val(1500, 3));
        let b: std::vec::Vec<_> = s.bins().collect();
        assert_eq!(b[0], (10 * 32, 5));
        assert!(b.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(b.contains(&(1500 * 32 + 3, 1)));
        assert_eq!(s.total(), 68);
    }
}
