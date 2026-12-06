import Lean
/-!
`kernel_decide`: close a decidable goal `P` by the kernel's evaluation of `decide P` alone. The
proof is `of_decide_eq_true (rfl : decide P = true)`, checked only by the kernel. `decide`
first reduces with the elaborator's `whnf`, and `rfl` on `lhs = "literal"` lets the kernel's
definitional check unfold both sides; on a translated program each takes many minutes where
the kernel evaluates `decide P` to `true` in seconds. The tactic asks the kernel first, so a
false or stuck goal is an error here, not at the declaration.
-/
namespace JsLean.Proof
open Lean Meta Elab Tactic

elab "kernel_decide" : tactic => withMainContext do
  let g ← getMainGoal
  let p ← instantiateMVars (← g.getType)
  if p.hasMVar then throwError "kernel_decide: the goal has metavariables"
  let inst ← synthInstance (mkApp (mkConst ``Decidable) p)
  let d := mkApp2 (mkConst ``Decidable.decide) p inst
  match Kernel.isDefEq (← getEnv) (← getLCtx) d (mkConst ``Bool.true) with
  | .ok true =>
    let h ← mkExpectedTypeHint (mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Bool) (mkConst ``Bool.true))
      (← mkEq d (mkConst ``Bool.true))
    g.assign (mkApp3 (mkConst ``of_decide_eq_true) p inst h)
    replaceMainGoal []
  | .ok false => throwError "kernel_decide: the kernel evaluates `decide` of the goal to `false`"
  | .error e => throwError "kernel_decide: kernel error {e.toMessageData {}}"

end JsLean.Proof
