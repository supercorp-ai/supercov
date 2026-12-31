//go:build race

package supercov

import "runtime"

// The recorder's synchronization cannot order the program's memory
// accesses. Ignore just the synchronization events of these two calls.
func lockVectors() {
	runtime.RaceDisable()
	mu.Lock()
	runtime.RaceEnable()
}

func unlockVectors() {
	runtime.RaceDisable()
	mu.Unlock()
	runtime.RaceEnable()
}
