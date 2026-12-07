import Lean
open Lean Meta Elab Command

/-- Kernel-whnf `e`; if the result is stuck on a recursor/matcher/projection whose major premise
is not a constructor, descend into that premise. Report the innermost stuck term. -/
initialize kstuckParent : IO.Ref Expr ← IO.mkRef (.bvar 0)

partial def kstuck (e : Expr) (depth : Nat := 0) : MetaM Expr := do
  if depth > 200 then return e
  let env ← getEnv
  let r ← match Kernel.whnf env (← getLCtx) e with
    | .ok r => pure r
    | .error _ => return e
  -- find a major premise to descend into
  let f := r.getAppFn
  let args := r.getAppArgs
  unless f.isConstOf ``Classical.choice do kstuckParent.set r
  match f with
  | .const n _ =>
    if let some (.recInfo ri) := env.find? n then
      let i := ri.numParams + ri.numMotives + ri.numMinors + ri.numIndices
      if h : i < args.size then return ← kstuck args[i] (depth+1)
    if let some info ← getMatcherInfo? n then
      let i := info.numParams + 1
      if h : i < args.size then return ← kstuck args[i] (depth+1)
    if let some (.quotInfo _) := env.find? n then
      if args.size > 5 then return ← kstuck args[5]! (depth+1)
    return r
  | .proj _ _ b => kstuck b (depth+1)
  | _ => return r

elab "#kstuck " t:term : command => liftTermElabM do
  let e ← Term.elabTerm t none
  Term.synthesizeSyntheticMVarsNoPostponing
  let e ← instantiateMVars e
  let r ← kstuck e
  logInfo m!"head: {r.getAppFn}\n{(toString (← ppExpr r)).take 1500}\nparent: {(toString (← ppExpr (← kstuckParent.get))).take 2500}"
