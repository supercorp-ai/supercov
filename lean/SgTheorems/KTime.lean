import SgTheorems.Harness
import SgGen
/-! `#sg_kernel "file" i`: whether the kernel evaluates `decide (outcome file i = "pass")` to
`true` (what `kernel_decide` checks) and how long that takes, as one JSON line. Used by
SgTests/kernel.sh, one process per test under a timeout (the kernel cannot be interrupted). -/
open Lean Meta Elab Command JsLean JsLean.Sg

elab "#sg_kernel " f:str i:num : command => liftTermElabM do
  let file := f.getString
  let n := i.getNat
  let lhs := mkApp3 (mkConst ``JsLean.Sg.outcome) (mkConst (progName file)) (mkStrLit file) (mkNatLit n)
  let goal ← mkEq lhs (mkStrLit "pass")
  let inst ← synthInstance (mkApp (mkConst ``Decidable) goal)
  let d := mkApp2 (mkConst ``Decidable.decide) goal inst
  let t0 ← IO.monoNanosNow
  let r := Kernel.whnf (← getEnv) (← getLCtx) d
  let ms := ((← IO.monoNanosNow) - t0).toFloat / 1e6
  let res := match r with
    | .ok v => if v.isConstOf ``Bool.true then "true" else if v.isConstOf ``Bool.false then "false" else "stuck"
    | .error _ => "error"
  IO.println (Json.compress (Json.mkObj [("file", file), ("i", n), ("kernel", res), ("ms", toJson ms)]))
