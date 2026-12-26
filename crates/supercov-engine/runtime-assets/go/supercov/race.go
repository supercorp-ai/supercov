//go:build race && !windows

package supercov

import (
	"syscall"
	"unsafe"
)

// Hits under the race detector is an array outside Go's own memory, where the
// detector follows nothing.
//
// A probe is a plain store, and two goroutines that run one line at the same
// time store the same value into the same slot. That harms nothing, but it is
// a race by the detector's rules: it reported it in the project's own code and
// failed the test. An instrumented file reads the same either way, as
// `Hits[5] = 2` stores through a pointer as it does into an array. What C, BD
// and remember write is marked go:norace instead.
var Hits = untracked()

func untracked() *[size]uint32 {
	memory, err := syscall.Mmap(-1, 0, 4*size, syscall.PROT_READ|syscall.PROT_WRITE, syscall.MAP_ANON|syscall.MAP_PRIVATE)
	if err != nil {
		return new([size]uint32)
	}
	return (*[size]uint32)(unsafe.Pointer(&memory[0]))
}
