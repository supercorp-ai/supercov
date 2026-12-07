import SgTheorems.Harness
import SgGen
/-! `sg-screen <test file>…`: each recorded test of each file run over the translated program,
one JSON line per test: file, index, name, outcome, evaluation time (compiled code), and what
the run reaches: the program-wide ids of the translated functions it called and the modules it
evaluated (indices into the test file's own program: the report's lines with that `program`). -/
open JsLean JsLean.Sg Lean

def main (files : List String) : IO Unit := do
  -- `SG_SKIP="file:i,…"`: tests not to run (a run that does not end cannot be interrupted)
  let skip := ((← IO.getEnv "SG_SKIP").getD "").splitOn ","
  for f in files do
    let some P := SgGen.programs.lookup f
      | IO.println (Json.compress (Json.mkObj [("file", f), ("outcome", "unsup no program (not translated)")]))
    let names := testNames P f
    if names.isEmpty then
      IO.println (Json.compress (Json.mkObj [("file", f), ("outcome", outcome P f 0)]))
    for (n, i) in names.zipIdx do
      if skip.contains s!"{f}:{i}" then
        IO.println (Json.compress (Json.mkObj [("file", f), ("i", i), ("test", n), ("outcome", "skipped: does not end")]))
        continue
      callTrace.set #[]
      let t0 ← IO.monoNanosNow
      let (o, mods) := outcomeModules P f i
      let o ← pure o
      let ms := ((← IO.monoNanosNow) - t0).toFloat / 1e6
      let calls := ((← callTrace.get).toList.mergeSort).eraseDups
      IO.println (Json.compress (Json.mkObj [("file", f), ("i", i), ("test", n), ("outcome", o),
        ("ms", toJson ms), ("calls", toJson calls), ("modules", toJson mods)]))
