package core

// Min-heap (4-ary) of staleness deadlines keyed by (deadline, series).
//
// It is lazy in both directions. A series' heap entry keeps its scheduled key
// while the series' true deadline is later and is re-keyed when it reaches the
// top (deadlines move later on almost every sample). A deadline that moves
// earlier (a table swap shortening the interval) pushes a second entry; the
// series records its live scheduled key in series.sched, and entries whose key
// differs from it, or whose series is no longer armed, are discarded when they
// surface. Invariant: the live key <= the true deadline, so popping in heap
// order fires exactly in ascending (deadline_ns, series) order (section 6.1).
// No position index is kept, so sifting touches only the heap array. Dead
// entries are also dropped in bulk when the heap is full (Filter.compactTimers);
// the heap is sized at twice the series capacity so that this is rare.

type timerEntry struct {
	deadline int64
	series   uint64
	idx      uint32
}

func (e *timerEntry) less(o *timerEntry) bool {
	return e.deadline < o.deadline || (e.deadline == o.deadline && e.series < o.series)
}

type timerHeap struct {
	heap []timerEntry
}

// newTimerHeap returns a heap for n series: room for 2n entries, live and dead.
func newTimerHeap(n int) timerHeap { return timerHeap{heap: make([]timerEntry, 0, 2*n)} }

// heapify restores the heap order of an arbitrary array.
func (h *timerHeap) heapify() {
	if len(h.heap) < 2 {
		return
	}
	for i := (len(h.heap) - 2) / heapArity; i >= 0; i-- {
		h.siftDown(i)
	}
}

const heapArity = 4

func (h *timerHeap) siftUp(i int) {
	e := h.heap[i]
	for i > 0 {
		p := (i - 1) / heapArity
		if !e.less(&h.heap[p]) {
			break
		}
		h.heap[i] = h.heap[p]
		i = p
	}
	h.heap[i] = e
}

func (h *timerHeap) siftDown(i int) {
	hp := h.heap
	n := len(hp)
	e := hp[i]
	for {
		c := heapArity*i + 1
		if c >= n {
			break
		}
		end := min(c+heapArity, n)
		m := c
		for j := c + 1; j < end; j++ {
			if hp[j].less(&hp[m]) {
				m = j
			}
		}
		if !hp[m].less(&e) {
			break
		}
		hp[i] = hp[m]
		i = m
	}
	hp[i] = e
}

func (h *timerHeap) push(idx uint32, series uint64, deadline int64) {
	h.heap = append(h.heap, timerEntry{deadline: deadline, series: series, idx: idx})
	h.siftUp(len(h.heap) - 1)
}

// rekeyTop moves the top entry to a later deadline.
func (h *timerHeap) rekeyTop(deadline int64) {
	h.heap[0].deadline = deadline
	h.siftDown(0)
}

func (h *timerHeap) pop() {
	n := len(h.heap) - 1
	h.heap[0] = h.heap[n]
	h.heap = h.heap[:n]
	if n > 0 {
		h.siftDown(0)
	}
}
