import SgTheorems.Harness
/-!
# Path splitting: a test for every value, one path at a time

`js_run` evaluates a lifted test (`outcomeLifted`, a constant of its body made a variable)
symbolically. Where the run branches on the variable (`if x.isNaN …`, `0.0 < x`, a match on
`x == "a"`), it is stuck; `js_split` case-splits on that condition and goes on in each branch from
where it stopped, depth first.

- `js_split [defs]`: prove the goal; a path whose run does not pass must contradict the
  hypotheses (the theorem's path condition).
- `js_split? [defs]`: explore: report each path (its conditions and how it ends) as a JSON line,
  and close the goal with `sorry`. Route 2 states one theorem per passing path, its conditions as
  hypotheses.
-/
namespace JsLean.Sg
open Lean Meta Elab Tactic JsLean.Proof

register_option js.splitFuel : Nat := { defValue := 100000, descr := "js_split: steps per run between splits" }
register_option js.splitDepth : Nat := { defValue := 8, descr := "js_split: splits per path" }

/-- Splits and paths as they are found, appended to the file `JS_SPLIT_LOG` names (messages only
appear when the command ends). -/
def splitLog (msg : String) : IO Unit := do
  let some f ← IO.getEnv "JS_SPLIT_LOG" | return
  let h ← IO.FS.Handle.mk f .append
  h.putStrLn s!"{(← IO.monoMsNow)} {msg}"
  h.flush

/-- The innermost run a stuck term is at. -/
partial def stuckRun (e : Expr) : Expr :=
  if e.isAppOfArity ``bindRes 5 then stuckRun (e.getArg! 2)
  else if e.isAppOfArity ``catchRes 4 || e.isAppOfArity ``capRes 2 then stuckRun (e.getArg! 1)
  else e

/-- The first condition in `p` (preorder, outside binders) that mentions a free variable: an
`if`'s proposition, or `b = true` for a `cond` or a `match` on a `Bool` `b`. -/
partial def branchCond? (p : Expr) : MetaM (Option Expr) := do
  if p.hasLooseBVars || !p.hasFVar then return none
  if (p.isAppOf ``ite || p.isAppOf ``dite) && p.getAppNumArgs ≥ 5 && (p.getArg! 1).hasFVar && !(p.getArg! 1).hasLooseBVars then
    return some (p.getArg! 1)
  if p.isAppOfArity ``cond 4 && (p.getArg! 1).hasFVar && !(p.getArg! 1).hasLooseBVars then
    return some (← mkEq (p.getArg! 1) (mkConst ``Bool.true))
  if let some n := p.getAppFn.constName? then
    if let some mi ← getMatcherInfo? n then
      let args := p.getAppArgs
      for k in [0:mi.numDiscrs] do
        let d := args[mi.getFirstDiscrPos + k]!
        if d.hasFVar && !d.hasLooseBVars && (← whnfR (← inferType d)).isConstOf ``Bool then
          return some (← mkEq d (mkConst ``Bool.true))
  for a in p.getAppArgs do
    if let some c ← branchCond? a then return some c
  match p with
  | .app f _ => if p.getAppArgs.isEmpty then branchCond? f else return none
  | .mdata _ b => branchCond? b
  | _ => return none

structure Path where
  conds : Array Expr
  /-- `pass`, or how the path ends: the goal left, `stuck`. -/
  ending : String

/-- Depth-first: run, and where the run is stuck on a condition, split on it. -/
partial def splitSearch (extra : Array Syntax) (explore : Bool) (conds : Array Expr) (depth : Nat) :
    TacticM (Array Path) := do
  let leaf (ending : String) : TacticM (Array Path) := do
    if ending != "pass" then
      unless explore do throwError "js_split: a path does not pass: {ending}"
      for g in ← getGoals do g.admit
      setGoals []
    splitLog s!"path of {conds.size} conditions: {ending.take 200}"
    return #[{ conds, ending }]
  let stuck ← tryCatchRuntimeEx (some <$> jsRunMain extra (js.splitFuel.get (← getOptions)) (stopAt := true))
    fun ex => do
      let msg := ((toString (← ex.toMessageData.toString)).take 200).toString
      discard <| leaf s!"error: {msg}"
      pure none
  let some stuck := stuck | return #[{ conds, ending := "error" }]
  match stuck with
  | none =>
    if (← getGoals).isEmpty then return ← leaf "pass"
    -- the run ended otherwise: does the path contradict its conditions?
    try
      evalTactic (← `(tactic| contradiction))
      return ← leaf "pass"
    catch _ =>
      let g ← getMainGoal
      return ← leaf ((toString (← ppExpr (← g.getType))).take 300).toString
  | some e =>
    let r := stuckRun e
    let p := if r.isAppOfArity ``JsLean.Proof.run 4 then r.getArg! 1 else r
    let some c ← branchCond? p | return ← leaf s!"stuck: {((toString (← ppExpr p)).take 300).toString}"
    if depth == 0 then return ← leaf "too many splits"
    splitLog s!"split on {((toString (← ppExpr c)).take 200).toString}"
    let g ← getMainGoal
    let (gT, gF) ← g.byCases c
    let mut out := #[]
    for (gi, ci) in [(gT, c), (gF, mkNot c)] do
      setGoals [gi.mvarId]
      out := out ++ (← withMainContext (splitSearch extra explore (conds.push ci) (depth - 1)))
    return out
where
  mkNot (c : Expr) : Expr := mkApp (mkConst ``Not) c

def jsSplitMain (extra : Array Syntax) (explore : Bool) : TacticM Unit := do
  let g ← getMainGoal
  let paths ← splitSearch extra explore #[] (js.splitDepth.get (← getOptions))
  if explore then
    for p in paths do
      let cs ← g.withContext <| p.conds.mapM fun c => do return toString (← ppExpr c)
      logInfo m!"{Json.compress (Json.mkObj [("conds", Json.arr (cs.map Json.str)), ("ending", p.ending)])}"

syntax (name := jsSplit) "js_split" (" [" term,* "]")? : tactic
syntax (name := jsSplitQ) "js_split?" (" [" term,* "]")? : tactic

elab_rules : tactic
  | `(tactic| js_split $[ [$ts,*]]?) => jsSplitMain ((ts.map (·.getElems.map (·.raw))).getD #[]) false
  | `(tactic| js_split? $[ [$ts,*]]?) => jsSplitMain ((ts.map (·.getElems.map (·.raw))).getD #[]) true

end JsLean.Sg
