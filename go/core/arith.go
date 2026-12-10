package core

import "math"

// Saturating int64 arithmetic (hot-path.md section 1).

func satAdd(a, b int64) int64 {
	c := a + b
	if (c > a) == (b > 0) {
		return c
	}
	if b > 0 {
		return math.MaxInt64
	}
	return math.MinInt64
}

func satSub(a, b int64) int64 {
	c := a - b
	if (c < a) == (b > 0) {
		return c
	}
	if b > 0 {
		return math.MinInt64
	}
	return math.MaxInt64
}

// satMul multiplies a by w > 0, saturating.
func satMul(a, w int64) int64 {
	if a == 0 || w == 0 {
		return 0
	}
	c := a * w
	if c/w != a {
		if (a < 0) != (w < 0) {
			return math.MinInt64
		}
		return math.MaxInt64
	}
	return c
}

// satMulU32 is sat_mul(a, f) for a u32 factor.
func satMulU32(a int64, f uint32) int64 { return satMul(a, int64(f)) }

// ewma3 is e + floor((x - e) / 8) (arithmetic shift is floor division).
func ewma3(e, x int64) int64 { return satAdd(e, satSub(x, e)>>3) }

// floorTo floors t to a multiple of w > 0, saturating.
func floorTo(t, w int64) int64 {
	q := t / w
	if t%w < 0 {
		q--
	}
	return satMul(q, w)
}

// lagMs is clamp(lag / 1_000_000, 0, u32::MAX).
func lagMs(lag int64) uint32 {
	if lag <= 0 {
		return 0
	}
	ms := lag / 1_000_000
	if ms > math.MaxUint32 {
		return math.MaxUint32
	}
	return uint32(ms)
}

func satIncU32(x uint32) uint32 {
	if x == math.MaxUint32 {
		return x
	}
	return x + 1
}

// target is the rung for window count c (section 7.2).
func target(c, budget uint32) Rung {
	cc, b := uint64(c), uint64(budget)
	switch {
	case cc <= b:
		return RungPass
	case cc <= 4*b:
		return RungDedup
	case cc <= 16*b:
		return RungSummarise
	default:
		return RungSample
	}
}

// absBits clears the sign bit (no arithmetic).
func absBits(v float64) float64 {
	return math.Float64frombits(math.Float64bits(v) &^ (1 << 63))
}

// mix is the splitmix64 finaliser used for open addressing.
func mix(x uint64) uint64 {
	z := x + 0x9e3779b97f4a7c15
	z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9
	z = (z ^ (z >> 27)) * 0x94d049bb133111eb
	return z ^ (z >> 31)
}
