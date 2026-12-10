package core

import "math"

// MaxBins is the number of sketch bins.
const MaxBins = 64

// Sketch is the fixed-size log-bucket histogram of section 7.4: up to 64
// (index, count) bins sorted by index, plus zero, negative and non-finite
// counters.
type Sketch struct {
	Zero      uint32
	Negative  uint32
	Nonfinite uint32
	n         uint8
	index     [MaxBins]uint16
	count     [MaxBins]uint32
}

// BinIndex is e*32 + m from the exponent and top 5 mantissa bits of a finite v > 0.
func BinIndex(v float64) uint16 {
	b := math.Float64bits(v)
	e := (b >> 52) & 0x7ff
	m := (b >> 47) & 0x1f
	return uint16(e*32 + m)
}

// Len is the number of bins in use.
func (s *Sketch) Len() int { return int(s.n) }

// Bin returns bin i as (index, count).
func (s *Sketch) Bin(i int) (uint16, uint32) { return s.index[i], s.count[i] }

// SetBins replaces the bins (for decoders); they must be sorted and at most 64.
func (s *Sketch) SetBins(idx []uint16, cnt []uint32) bool {
	if len(idx) != len(cnt) || len(idx) > MaxBins {
		return false
	}
	for i := 1; i < len(idx); i++ {
		if idx[i-1] >= idx[i] {
			return false
		}
	}
	s.n = uint8(len(idx))
	copy(s.index[:], idx)
	copy(s.count[:], cnt)
	return true
}

// Reset clears the sketch.
func (s *Sketch) Reset() { *s = Sketch{} }

// Total is the number of values inserted (saturating counters summed).
func (s *Sketch) Total() uint64 {
	t := uint64(s.Zero) + uint64(s.Negative) + uint64(s.Nonfinite)
	for i := 0; i < int(s.n); i++ {
		t += uint64(s.count[i])
	}
	return t
}

// Insert adds one value.
func (s *Sketch) Insert(v float64) {
	if math.IsNaN(v) || math.IsInf(v, 0) {
		s.Nonfinite = satIncU32(s.Nonfinite)
		return
	}
	if v == 0 {
		s.Zero = satIncU32(s.Zero)
		return
	}
	if v < 0 {
		s.Negative = satIncU32(s.Negative)
		return
	}
	ix := BinIndex(v)
	n := int(s.n)
	lo, hi := 0, n
	for lo < hi {
		mid := (lo + hi) / 2
		if s.index[mid] < ix {
			lo = mid + 1
		} else {
			hi = mid
		}
	}
	pos := lo
	if pos < n && s.index[pos] == ix {
		s.count[pos] = satIncU32(s.count[pos])
		return
	}
	if n < MaxBins {
		for i := n; i > pos; i-- {
			s.index[i] = s.index[i-1]
			s.count[i] = s.count[i-1]
		}
		s.index[pos] = ix
		s.count[pos] = 1
		s.n++
		return
	}
	// 65 bins would result: the two lowest merge into the lower index.
	switch pos {
	case 0:
		s.index[0] = ix
		s.count[0] = satIncU32(s.count[0])
	case 1:
		s.count[0] = satIncU32(s.count[0])
	default:
		c := uint64(s.count[0]) + uint64(s.count[1])
		if c > math.MaxUint32 {
			c = math.MaxUint32
		}
		s.count[0] = uint32(c)
		for i := 1; i < pos-1; i++ {
			s.index[i] = s.index[i+1]
			s.count[i] = s.count[i+1]
		}
		s.index[pos-1] = ix
		s.count[pos-1] = 1
	}
}
