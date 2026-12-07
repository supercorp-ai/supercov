import JsLean
/-!
# A linked program, as the theorems use it

`SgTests/gen.sh` links each test file with only the modules it reaches, as its own program
(`SgGen.P_<test module>`); `prog` there is this record of it. The harness runs a test over the
program it is given, so a theorem's statement names its program: the kernel then sees only the
modules that test reaches.
-/
namespace JsLean.Sg

structure Prog where
  /-- Every module's functions by program-wide id; one unit of fuel per call. -/
  dispatch : Nat → Dispatch
  moduleIndex : String → Option Nat
  /-- Link, instantiate and evaluate a module and what it imports. -/
  evaluate : Nat → Nat → JS Unit
  exportTable : Array (List (String × Nat × Nat))

/-- The name of a test file's program: `tests/a-b.test.ts` ↦ `SgGen.P_tests_a_b_test.prog`. -/
def progName (file : String) : Lean.Name :=
  let m := ((file.dropEnd 3).toString).map fun c => if c.isAlphanum then c else '_'
  .str (.str (.str .anonymous "SgGen") s!"P_{m}") "prog"

end JsLean.Sg
