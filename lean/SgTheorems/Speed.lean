import SgTheorems.Harness
import SgGen
/-! `#sg_speed "file" i`: the cost of checking one test's theorem `outcome file i = "pass"` four
ways, as one JSON line (milliseconds):
- `tactic`: `kernel_decide`'s own kernel evaluation of `decide` (before the declaration);
- `decl`: the kernel checking the stored proof term `of_decide_eq_true (Eq.refl true)` when the
  declaration is added (what re-checking a stored proof costs: no tactic, no elaboration);
- `native`: `native_decide` (the compiled program decides it; trusts the compiler);
- `eval`: the compiled run alone (what the screen measures). -/
open Lean Meta Elab Command JsLean JsLean.Sg

def msSince (t0 : Nat) : IO Float := do return ((← IO.monoNanosNow) - t0).toFloat / 1e6

elab "#sg_speed " f:str i:num : command => do
  let file := f.getString
  let n := i.getNat
  let row ← liftTermElabM do
    let lhs := mkApp3 (mkConst ``JsLean.Sg.outcome) (mkConst (progName file)) (mkStrLit file) (mkNatLit n)
    let goal ← mkEq lhs (mkStrLit "pass")
    let inst ← synthInstance (mkApp (mkConst ``Decidable) goal)
    let d := mkApp2 (mkConst ``Decidable.decide) goal inst
    let t0 ← IO.monoNanosNow
    let ok := Kernel.isDefEq (← getEnv) (← getLCtx) d (mkConst ``Bool.true) matches .ok true
    let tactic ← msSince t0
    let h ← mkExpectedTypeHint (mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Bool) (mkConst ``Bool.true))
      (← mkEq d (mkConst ``Bool.true))
    let prf := mkApp3 (mkConst ``of_decide_eq_true) goal inst h
    let name := Name.mkSimple s!"sgSpeed_{n}_{hash file}"
    let t1 ← IO.monoNanosNow
    -- the kernel itself, synchronously (`addDecl` hands the check to a background task)
    let declOk := (Kernel.Environment.addDeclCore (← getEnv).toKernelEnv 0 100000
      (.thmDecl { name, levelParams := [], type := goal, value := prf }) none) matches .ok _
    let decl ← msSince t1
    let t2 ← IO.monoNanosNow
    let o := match SgGen.programs.lookup file with | some P => outcome P file n | none => "no program"
    let o ← pure o
    let eval ← msSince t2
    return (ok && declOk, tactic, decl, eval, o == "pass")
  let (ok, tactic, decl, eval, evalOk) := row
  let stx ← match Parser.runParserCategory (← getEnv) `command
      s!"theorem sgNative_{n}_{hash file} : JsLean.Sg.outcome {progName file} {String.quote file} {n} = \"pass\" := by native_decide" with
    | .ok s => pure s
    | .error e => throwError e
  let t3 ← IO.monoNanosNow
  let msgs0 := (← get).messages.toList.length
  elabCommand stx
  let native ← msSince t3
  let nativeOk := (← get).messages.toList.length == msgs0
  IO.println (Json.compress (Json.mkObj [("file", file), ("i", n), ("kernel_ok", ok),
    ("tactic", toJson tactic), ("decl", toJson decl), ("native_ok", nativeOk), ("native", toJson native),
    ("eval_ok", evalOk), ("eval", toJson eval)]))
