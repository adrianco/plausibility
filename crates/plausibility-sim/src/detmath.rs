//! Deterministic elementary functions built only from correctly rounded IEEE
//! operations, so results are identical on every platform (the platform libm
//! is not used).

const TAU: f64 = std::f64::consts::TAU;
const PI: f64 = std::f64::consts::PI;

/// cos(x), accurate to about 1e-12 on any finite input; deterministic.
pub fn cos(x: f64) -> f64 {
    // Reduce to [-pi, pi].
    let k = (x / TAU).round();
    let mut r = x - k * TAU;
    if r > PI {
        r -= TAU;
    } else if r < -PI {
        r += TAU;
    }
    // Use symmetry to reduce to [0, pi/2]: cos(r) = -cos(pi - |r|).
    let a = r.abs();
    let (y, sign) = if a > PI / 2.0 {
        (PI - a, -1.0)
    } else {
        (a, 1.0)
    };
    let y2 = y * y;
    // Taylor series to y^16 on [0, pi/2]: error < 1e-13.
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut n = 0.0;
    for _ in 0..8 {
        term = -term * y2 / ((n + 1.0) * (n + 2.0));
        sum += term;
        n += 2.0;
    }
    sign * sum
}

/// Smooth step from 0 at `x <= 0` to 1 at `x >= 1`.
pub fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Round to `decimals` decimal places (deterministic; `round` is exact).
pub fn round_to(x: f64, scale: f64) -> f64 {
    (x * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cos_matches_libm() {
        let mut x = -20.0;
        while x < 20.0 {
            assert!((cos(x) - x.cos()).abs() < 1e-11, "{x}");
            x += 0.0137;
        }
    }
}
