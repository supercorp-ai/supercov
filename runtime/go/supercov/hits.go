//go:build !race

package supercov

// Hits is the array every probe stores into, reset at each test boundary.
//
// This is the shape Go's own cover tool and JaCoCo both settled on: a probe is
// a single store into an array the code already holds, not a call that has to
// find the array first. Its size is a constant, so `Hits[5] = 2` is one move
// with no bounds check and no path that panics: the compiler has that much
// less to compile in every function a suite's packages have.
//
// Under the race detector it is something else: see race.go.
var Hits [size]uint32

func lockVectors()   { mu.Lock() }
func unlockVectors() { mu.Unlock() }
