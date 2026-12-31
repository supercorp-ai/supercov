// These tests provoke the concurrent access the runtime is built to notice and
// discard. Run them with -race too: a project's suite does, and none of what
// the runtime does may be a race the detector fails that suite for.

package supercov

import (
	"sync"
	"testing"
)

// Probes are a store into one shared array, and attribution is a sweep of that
// array at each boundary. Two tests open at once share the array, so the sweep
// credits hits to whoever is current. The harness keeps t.Parallel() tests out
// of attribution by reading the source, but a helper that makes the call slips
// past that, so the runtime backstops it: stop attributing rather than report
// numbers nobody can trust.
//
// Both hits and completed condition vectors remain valid across the run.
func TestConcurrentTestsLoseAttributionRatherThanGetItWrong(t *testing.T) {
	Arm(4, []uint8{2})

	var started sync.WaitGroup
	var finished sync.WaitGroup
	started.Add(2)
	finished.Add(2)
	for _, name := range []string{"first", "second"} {
		go func() {
			defer finished.Done()
			done := EnterTest(name)
			var v Vector
			C(&v, 0, true)
			C(&v, 1, true)
			BD(1, 2, 0, &v, true)
			// Both are open before either closes, so the overlap is certain
			// rather than a race this test hopes to lose.
			started.Done()
			started.Wait()
			done()
		}()
	}
	finished.Wait()

	if len(records) != 0 {
		t.Errorf("attribution nobody can trust should be absent, got %d records", len(records))
	}
	if !overlapped {
		t.Error("the overlap should have been noticed")
	}
	reached := false
	for _, value := range global {
		if value != 0 {
			reached = true
		}
	}
	if !reached {
		t.Error("run-wide totals are a union and should survive the overlap")
	}
	if got := runWide[0]; len(got) != 1 || got[0] != 3|(3<<packedValueShift)|(1<<packedOutcomeShift) {
		t.Errorf("want one run-wide true/true vector, got %v", got)
	}
}

// Goroutines a test starts run one line, and evaluate one decision, at the
// same time, while the test's end or a server's clock sweeps what they wrote.
func TestGoroutinesRunOneLineAtTheSameTime(t *testing.T) {
	Arm(6, []uint8{2, 2})
	done := EnterTest("goroutines")
	var group sync.WaitGroup
	for n := 0; n < 8; n++ {
		group.Add(1)
		go func(n int) {
			defer group.Done()
			var v Vector
			for i := 0; i < 300; i++ {
				Hits[0] = 1
				if BD(1, 2, 0, &v, C(&v, 0, i%2 == 0) && C(&v, 1, n%2 == 0)) {
					P(3)
				}
				if B(4, 5, i > 100) && CV(&v, 0, n > 2) {
					BDV(1, 2, 1, &v, CV(&v, 1, i > 200))
				}
			}
		}(n)
	}
	for i := 0; i < 50; i++ {
		mu.Lock()
		harvest()
		mu.Unlock()
	}
	group.Wait()
	done()
	for index, value := range global {
		if value == 0 {
			t.Errorf("probe %d was reached and is not recorded", index)
		}
	}
	if len(records) != 1 || len(records[0].probes) < len(global) {
		t.Errorf("the test ran every line: %v", records)
	}
}

// A decision can outgrow its first block. Each goroutine records every
// combination, in a different order. The test should see each one once.
func TestConcurrentVectorsBeyondFirstBlock(t *testing.T) {
	Arm(4, []uint8{6})
	done := EnterTest("many")
	var group sync.WaitGroup
	for offset := 0; offset < 8; offset++ {
		group.Add(1)
		go func(offset int) {
			defer group.Done()
			var v Vector
			for i := 0; i < 64; i++ {
				bits := (offset + i) % 64
				for at := uint8(0); at < 6; at++ {
					C(&v, at, bits&(1<<at) != 0)
				}
				BD(1, 2, 0, &v, bits != 0)
			}
		}(offset)
	}
	group.Wait()
	done()
	if got := len(records[0].vectors); got != 64 {
		t.Fatalf("recorded %d vectors, want 64", got)
	}
	want := make(map[uint64]bool)
	for bits := uint64(0); bits < 64; bits++ {
		key := 63 | bits<<packedValueShift
		if bits != 0 {
			key |= 1 << packedOutcomeShift
		}
		want[key] = true
	}
	for _, hit := range records[0].vectors {
		if hit.decision != 0 || !want[hit.key] {
			t.Fatalf("unexpected or repeated vector %v", hit)
		}
		delete(want, hit.key)
	}
	EnterTest("empty")()
	if got := records[1].vectors; len(got) != 0 {
		t.Fatalf("next test inherited vectors %v", got)
	}
}
