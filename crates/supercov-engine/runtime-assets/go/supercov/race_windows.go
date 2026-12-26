//go:build race

package supercov

import (
	"syscall"
	"unsafe"
)

// Hits under the race detector is an array outside Go's own memory: see
// race.go.
var Hits = untracked()

func untracked() *[size]uint32 {
	const commitAndReserve, readWrite = 0x3000, 0x04
	address, _, _ := syscall.NewLazyDLL("kernel32.dll").NewProc("VirtualAlloc").
		Call(0, 4*size, commitAndReserve, readWrite)
	if address == 0 {
		return new([size]uint32)
	}
	// Windows' memory, which Go neither moves nor frees.
	return *(**[size]uint32)(unsafe.Pointer(&address))
}
