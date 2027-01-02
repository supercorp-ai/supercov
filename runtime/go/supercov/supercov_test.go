package supercov

import (
	"bytes"
	"os"
	"path/filepath"
	"strconv"
	"testing"
)

func vectorsPerTest(t *testing.T) map[string]int {
	t.Helper()
	counts := make(map[string]int, len(records))
	for _, record := range records {
		counts[record.name] = len(record.vectors)
	}
	return counts
}

// Per-test MC/DC is what credits an obligation to the test that discharges it,
// so two tests producing the same vector must both record it. The inline
// recent-key cache exists to keep a looping decision off the slow path, and it
// once outlived the test whose slots it stood in for: the second test to reach
// a vector was told it had already been recorded and recorded nothing.
func TestEveryTestRecordsAVectorItProduces(t *testing.T) {
	Arm(4, []uint8{2})

	for _, name := range []string{"first", "second", "third"} {
		done := EnterTest(name)
		var v Vector
		C(&v, 0, true)
		C(&v, 1, true)
		BD(1, 2, 0, &v, true)
		done()
	}

	for name, count := range vectorsPerTest(t) {
		if count != 1 {
			t.Errorf("test %q recorded %d vectors, want 1", name, count)
		}
	}
}

// The cache must not go the other way either: distinct vectors within one test
// are distinct obligations, and collapsing them would overstate MC/DC.
func TestOneTestRecordsEachDistinctVectorOnce(t *testing.T) {
	Arm(4, []uint8{2})

	done := EnterTest("only")
	for round := 0; round < 50; round++ {
		// Alternate the vector so the two-entry cache is exercised, and repeat
		// each one so a hit is the common case.
		second := round%2 == 0
		var v Vector
		C(&v, 0, true)
		C(&v, 1, second)
		BD(1, 2, 0, &v, second)
	}
	done()

	if got := vectorsPerTest(t)["only"]; got != 2 {
		t.Errorf("recorded %d distinct vectors across 50 evaluations, want 2", got)
	}
}

// A decision whose conditions record its ends stores the one it came to and
// nothing for the conditions before it, and gives back each value with the
// type it had.
func TestAConditionStoresTheEndItIs(t *testing.T) {
	type flag bool
	Arm(4, []uint8{2})

	reached := func(name string, evaluate func()) map[uint32]uint32 {
		done := EnterTest(name)
		evaluate()
		done()
		probes := map[uint32]uint32{}
		for _, record := range records {
			if record.name == name {
				for _, hit := range record.probes {
					probes[hit.index] = hit.value
				}
			}
		}
		return probes
	}
	for _, at := range []struct {
		name     string
		evaluate func() bool
		value    bool
		end      uint32
	}{
		{"T true", func() bool { return T(1, true) }, true, 1},
		{"T false", func() bool { return T(1, false) }, false, 0},
		{"F true", func() bool { return F(2, true) }, true, 0},
		{"F false", func() bool { return F(2, false) }, false, 2},
		{"TV true", func() bool { var v flag = TV(3, flag(true)); return bool(v) }, true, 3},
		{"TV false", func() bool { return bool(TV(3, flag(false))) }, false, 0},
		{"FV true", func() bool { return bool(FV(1, flag(true))) }, true, 0},
		{"FV false", func() bool { var v flag = FV(1, flag(false)); return bool(v) }, false, 1},
		{"BV true", func() bool { var v flag = BV(2, 3, flag(true)); return bool(v) }, true, 2},
		{"BV false", func() bool { return bool(BV(2, 3, flag(false))) }, false, 3},
		{"T past the array", func() bool { return T(1000, true) }, true, 0},
		{"F past the array", func() bool { return F(1000, false) }, false, 0},
	} {
		var value bool
		probes := reached(at.name, func() { value = at.evaluate() })
		if value != at.value {
			t.Errorf("%s gave %v", at.name, value)
		}
		want := 1
		if at.end == 0 {
			want = 0
		}
		if len(probes) != want || (want == 1 && probes[at.end] != 2) {
			t.Errorf("%s recorded %v, want end %d", at.name, probes, at.end)
		}
	}
}

// A test binary killed while it writes leaves what it wrote before.
func TestWritingThatStopsLeavesTheEvidenceThereWas(t *testing.T) {
	Arm(1, nil)
	path := filepath.Join(t.TempDir(), "package")
	if err := Write(path); err != nil {
		t.Fatal(err)
	}
	written, err := os.ReadFile(path)
	if err != nil || len(written) == 0 {
		t.Fatalf("wrote %d bytes: %v", len(written), err)
	}
	// Nothing else is left beside it.
	if beside, _ := os.ReadDir(filepath.Dir(path)); len(beside) != 1 {
		t.Fatalf("left %v", beside)
	}
	// What is written goes elsewhere first: here it cannot be.
	partial := path + "." + strconv.Itoa(os.Getpid()) + ".partial"
	if err := os.Mkdir(partial, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := Write(path); err == nil {
		t.Fatal("wrote over a directory")
	}
	if after, _ := os.ReadFile(path); !bytes.Equal(after, written) {
		t.Fatalf("%d bytes became %d", len(written), len(after))
	}
}

type outcomeOnly struct{}

func (outcomeOnly) Failed() bool  { return false }
func (outcomeOnly) Skipped() bool { return true }

func TestResultWithoutACleanupHook(t *testing.T) {
	Arm(1, nil)
	Test(outcomeOnly{}, "skip")()
	if len(records) != 1 || records[0].status != "skipped" {
		t.Fatalf("got %v", records)
	}
}

func TestHarvestKeepsIsolatedHitsAcrossEmptyBlocks(t *testing.T) {
	previous := global
	pending := append([]uint32(nil), Hits[:]...)
	defer func() {
		global = previous
		copy(Hits[:], pending)
	}()
	clear(Hits[:])
	global = make([]uint32, 51)
	Arm(len(global), nil)

	// Leave the middle block empty. Each position in the first block
	// must be enough on its own to keep the block, even for the high bit.
	for offset := 0; offset < 16; offset++ {
		done := EnterTest(strconv.Itoa(offset))
		want := []probeHit{{uint32(offset), 1 << 31}, {32, 1}, {47, 2}, {50, 3}}
		for _, hit := range want {
			Hits[hit.index] = hit.value
		}
		done()

		got := records[offset].probes
		if len(got) != len(want) {
			t.Fatalf("offset %d: got %v, want %v", offset, got, want)
		}
		for i, hit := range want {
			if got[i] != hit || global[hit.index] != hit.value || Hits[hit.index] != 0 {
				t.Fatalf("offset %d: got %v, total %d, pending %d for %v",
					offset, got[i], global[hit.index], Hits[hit.index], hit)
			}
		}
	}
}
