import JsLean.Proof.Run
import JsLean.Proof.Ground
import JsLean.Proof.Data
/-!
# `js_run`: evaluating a translated run inside a proof

A theorem about translated code talks about `run P E h` for a program `P` that is concrete (the
module's own functions) except for the user data the theorem quantifies over. `js_run` rewrites
that run to its result, one step at a time, in JavaScript's evaluation order:

* `bindRes r f E` with `r` a result: `bindRes_ok` / `bindRes_error` (the continuation `f` is only
  looked at now, with its argument known);
* `run P E h`: beta/zeta/projection and matches on constructors (definitional, no proof);
  the run lemmas (`run_bind`, `run_pure`, `run_get`, …) and the stepping lemmas tagged
  `js_step`; for an `if`, a `match` or a loop over a known array, `simp` with the data simp set
  (`js_simp`: heap arrays, closed facts by kernel reduction, the theorem's hypotheses); otherwise
  the head definition is unfolded one level.

Simp never sees the program ahead of the step being taken, so code that has not run yet is never
expanded. Every step is an equation the kernel checks; definitional steps cost it an unfolding.
-/
namespace JsLean.Proof
open Lean Meta Elab Tactic

/-- Stepping lemmas: equations `run (op …) E h = …` the evaluator tries before unfolding `op`. -/
initialize jsStepExt : SimpleScopedEnvExtension Name (Array Name) ←
  registerSimpleScopedEnvExtension { addEntry := fun s n => s.push n, initial := #[] }

syntax (name := jsStepAttr) "js_step" : attr
initialize registerBuiltinAttribute {
  name := `jsStepAttr
  descr := "a stepping lemma `run (op …) E h = …` for `js_run`"
  add := fun decl _ kind => jsStepExt.add decl kind
}

register_option js.closedRuns : Bool := {
  defValue := false
  descr := "js_run: evaluate a closed run (start-up) with the kernel, its heap kept as a checkpoint. \
    The kernel's evaluation is unbounded: only for code it can run (no well-founded string loops)." }

structure EvalCfg where
  ctx : Simp.Context
  simprocs : Simp.SimprocsArray
  /-- Definitions `js_run` must not unfold (they are stepped by lemmas, or kept abstract). -/
  noUnfold : NameSet := {}
  /-- The declaration being proved: checkpoints are auxiliary definitions under its name. -/
  declName : Name := `jsRun
  /-- Evaluate closed runs with the kernel (`js.closedRuns`). -/
  closedRuns : Bool := false

def simpData (cfg : EvalCfg) (e : Expr) : MetaM Simp.Result := do
  let (r, _) ← Lean.Meta.simp e cfg.ctx cfg.simprocs
  return r

/-- `((.ok a, h), l)` or `((.error e, h), l)`: the result of a step. -/
def isResult (e : Expr) : Bool :=
  e.isAppOfArity ``Prod.mk 4 && (e.getArg! 2).isAppOfArity ``Prod.mk 4 &&
    (let x := (e.getArg! 2).getArg! 2; x.isAppOfArity ``Except.ok 3 || x.isAppOfArity ``Except.error 3)

/-- Rewrite `e` at its head with the equation `c` (a theorem applied to nothing, or a hypothesis);
hypotheses of `c` are discharged by `simp` with the data simp set. -/
def rewriteHeadWith? (cfg : EvalCfg) (c : Expr) (e : Expr) : MetaM (Option Simp.Result) := do
  let (xs, bis, ty) ← forallMetaTelescopeReducing (← inferType c)
  let some (_, lhs, rhs) := ty.eq? | return none
  unless ← withReducible (isDefEq lhs e) do return none
  for x in xs, bi in bis do
    if (← x.mvarId!.isAssigned) then continue
    let t ← instantiateMVars (← inferType x)
    if bi.isInstImplicit then
      let some inst ← synthInstance? t | return none
      unless ← isDefEq x inst do return none
    else if (← isProp t) then
      let r ← simpData cfg t
      unless r.expr.isTrue do return none
      x.mvarId!.assign (← mkOfEqTrue (← r.getProof))
  let rhs ← instantiateMVars rhs
  let prf ← instantiateMVars (mkAppN c xs)
  if rhs.hasExprMVar || prf.hasExprMVar then return none
  return some { expr := rhs, proof? := some prf }

/-- `rewriteHeadWith?` with the named theorem. -/
def rewriteHead? (cfg : EvalCfg) (thm : Name) (e : Expr) : MetaM (Option Simp.Result) := do
  rewriteHeadWith? cfg (← mkConstWithFreshMVarLevels thm) e

/-- The theorem's hypotheses that are stepping equations `∀ …, run P E h = …`: a callee given by
its specification (a function variable `g` and `hg : ∀ …, run (g …) E h = …`) is stepped by it. -/
def hypSteps : MetaM (Array Expr) := do
  let mut out := #[]
  for d in ← getLCtx do
    if d.isImplementationDetail then continue
    let ty ← instantiateMVars d.type
    let ok ← forallTelescopeReducing ty fun _ b => pure <| match b.eq? with
      | some (_, lhs, _) => lhs.isAppOfArity ``run 4
      | none => false
    if ok then out := out.push d.toExpr
  return out

def runLemmas : Array Name := #[``run_capture, ``run_tryCatch, ``run_bind, ``run_pure, ``run_map, ``run_seqRight, ``run_discard,
  ``run_get, ``run_getThe, ``run_traceCall, ``run_set, ``run_modify, ``run_read, ``run_throw, ``run_throwThe,
  ``run_forIn_range'_succ, ``run_forIn_range'_zero]

/-- Heads that `simp` (data set) steps: conditions, matches, loops over known arrays. -/
def simpHeads : List Name := [``ite, ``dite, ``forIn, ``forIn', ``Array.mapM, ``List.mapM,
  ``Array.forM, ``List.forM, ``Array.foldlM, ``List.foldlM, ``Array.anyM, ``Array.allM,
  ``Option.getD, ``cond]

/-- Rebuild `run P E h` (or a `bindRes`) with one argument replaced, through `congrArg`. -/
def congrAt (e : Expr) (i : Nat) (r : Simp.Result) : MetaM Simp.Result := do
  let args := e.getAppArgs
  let f ← withLocalDeclD `x (← inferType (args[i]!)) fun x => do
    mkLambdaFVars #[x] (mkAppN e.getAppFn (args.set! i x))
  let res ← Simp.mkCongrArg f r
  return { res with expr := mkAppN e.getAppFn (args.set! i r.expr) }

/-- Library bodies elaborated against an unfolded `JS` carry `fun α => ReaderT Ext (…) α` for the
monad and the expanded structure of `instMonadJS` for its instance; put the names back
(definitionally) so lemmas about `JS` match. -/
def canonJS (e : Expr) : Expr :=
  e.replace fun x =>
    if x.isLambda && x.bindingBody!.isAppOfArity ``ReaderT 3 && (x.bindingBody!.getArg! 0).isConstOf ``Ext &&
        x.bindingBody!.getArg! 2 == .bvar 0 then
      some (mkConst ``JS)
    else if x.isAppOf ``Monad.mk && (x.find? (fun y => y.isConstOf ``instMonadJS._aux_13)).isSome then
      some (mkConst ``instMonadJS)
    else none

/-- Unfold constants that name data (not functions, types or instances): a module's tables. -/
def unfoldTables (p : Expr) : MetaM Expr := do
  let mut cs : Array Name := #[]
  for c in p.getUsedConstants do
    let some info := (← getEnv).find? c | continue
    unless info.isDefinition do continue
    if info.levelParams.length > 0 then continue
    let t := info.type
    if t.isForall || (← isTypeFormerType t) || (← isClass? t).isSome || t.isProp then continue
    if (← isProp t) then continue
    cs := cs.push c
  if cs.isEmpty then return p
  let mut q := p
  for c in cs do
    let some v := ((← getEnv).find? c).bind (·.value?) | continue
    q := q.replace fun x => if x.isConstOf c then some v else none
  return q

/-- Closed reads of a checkpoint heap's fields in `e`, each replaced by its kernel normal form. -/
def readCheckpoints (e : Expr) : MetaM Expr := do
  unless (e.find? fun s => s.constName?.any (·.toString.contains "jsCheckpoint")).isSome do return e
  Meta.transform e (post := fun s => do
    if s.hasFVar || s.hasMVar || s.hasLooseBVars then return .continue
    -- only the small fields: the objects, modules and globals are the checkpoint's bulk
    let small := [3, 5, 6, 7, 8, 10, 13]  -- nextCoro modState extAliases steps clock nextTimer running
    let isField ← match s with
      | .proj ``Heap i _ => pure (small.contains i)
      | _ => match s.getAppFn.constName? with
        | some n => pure ((← getProjectionFnInfo? n).any (fun i => i.ctorName == ``Heap.mk && small.contains i.i) &&
            s.getAppNumArgs == 1)
        | none => pure false
    if isField then return .done (← kernelNf s 1000000) else return .continue)

/-- `if c then t else e` (or `dite`) whose condition has no variable: the kernel decides `c`, and
the step is the branch (`if_pos` / `if_neg` with `of_decide_eq_true rfl`). -/
def closedIte? (p : Expr) : MetaM (Option Simp.Result) := do
  unless p.isAppOfArity ``ite 5 || p.isAppOfArity ``dite 5 do return none
  let c := p.getArg! 1
  let inst := p.getArg! 2
  if c.hasFVar || c.hasMVar || c.hasLooseBVars || inst.hasFVar || inst.hasMVar then return none
  let b ← kernelNf (mkApp2 (mkConst ``Decidable.decide) c inst) 1000000
  let us := p.getAppFn.constLevels!
  let (α, t, f) := (p.getArg! 0, p.getArg! 3, p.getArg! 4)
  let isD := p.isAppOfArity ``dite 5
  if b.isConstOf ``Bool.true then
    let h := mkApp3 (mkConst ``of_decide_eq_true) c inst (← mkEqRefl (mkConst ``Bool.true))
    let thm := if isD then ``dif_pos else ``if_pos
    let rhs := if isD then (mkApp t h).headBeta else t
    return some { expr := rhs, proof? := mkAppN (mkConst thm us) #[c, inst, h, α, t, f] }
  if b.isConstOf ``Bool.false then
    let h := mkApp3 (mkConst ``of_decide_eq_false) c inst (← mkEqRefl (mkConst ``Bool.false))
    let thm := if isD then ``dif_neg else ``if_neg
    let rhs := if isD then (mkApp f h).headBeta else f
    return some { expr := rhs, proof? := mkAppN (mkConst thm us) #[c, inst, h, α, t, f] }
  return none

partial def step (cfg : EvalCfg) (e : Expr) : MetaM (Option Simp.Result) := do
  if e.isAppOfArity ``bindRes 5 then
    let r := e.getArg! 2
    if isResult r then
      -- Normalise the value and the heap before continuing with them.
      let rn ← simpData cfg r
      if rn.expr != r then return some (← congrAt e 2 rn)
      for thm in [``bindRes_ok, ``bindRes_error] do
        if let some res ← rewriteHead? cfg thm e then
          return some { res with expr := res.expr.headBeta }
      return none
    let some rr ← step cfg r | return none
    return some (← congrAt e 2 rr)
  if e.isAppOfArity ``capRes 2 then
    let r := e.getArg! 1
    if isResult r then
      if let some res ← rewriteHead? cfg ``capRes_result e then return some res
      return none
    let some rr ← step cfg r | return none
    return some (← congrAt e 1 rr)
  if e.isAppOfArity ``catchRes 4 then
    let r := e.getArg! 1
    if isResult r then
      let rn ← simpData cfg r
      if rn.expr != r then return some (← congrAt e 1 rn)
      for thm in [``catchRes_ok, ``catchRes_error] do
        if let some res ← rewriteHead? cfg thm e then return some res
      return none
    let some rr ← step cfg r | return none
    return some (← congrAt e 1 rr)
  unless e.isAppOfArity ``run 4 do return none
  -- a closed run (start-up: modules, a test's registration) is the kernel's to evaluate whole;
  -- the heap it leaves becomes a checkpoint, an auxiliary definition `simp` treats as an atom
  -- (the kernel unfolds it to read it)
  if cfg.closedRuns && !e.hasFVar && !e.hasMVar then
    let r ← kernelNf e 1000000
    if isResult r then
      let st := r.getArg! 2
      let h := st.getArg! 3
      let r ← if h.approxDepth < 8 then pure r else do
        let mut k := 0
        while (← getEnv).contains (cfg.declName.str s!"jsCheckpoint{k}") do k := k + 1
        let c ← mkAuxDefinition (cfg.declName.str s!"jsCheckpoint{k}") (mkConst ``Heap) h (compile := false)
        setReducibilityStatus c.constName! .irreducible
        pure (mkAppN r.getAppFn (r.getAppArgs.set! 2 (mkAppN st.getAppFn (st.getAppArgs.set! 3 c))))
      return some { expr := r, proof? := some (← mkExpectedTypeHint (← mkEqRefl r) (← mkEq e r)) }
  let p := e.getArg! 1
  -- a field of a checkpoint (`(jsCheckpoint0).extAliases`, read after `get`) is closed: the
  -- kernel reads it, so that what the program does with it can go on
  let pc ← readCheckpoints p
  if pc != p then
    return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 pc), proof? := none }
  let p' := canonJS (← whnfCore p)
  if p' != p then
    return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 p'), proof? := none }
  for thm in runLemmas ++ jsStepExt.getState (← getEnv) do
    if let some res ← rewriteHead? cfg thm e then return some res
  for hyp in ← hypSteps do
    if let some res ← rewriteHeadWith? cfg hyp e then return some res
  let head := p.getAppFn.constName?
  let isMatch ← match head with
    | some n => pure (← getMatcherInfo? n).isSome
    | none => pure false
  if isMatch then
    -- a match on constructors: its branch, definitionally (no equation lemmas needed)
    if let .reduced p' ← Meta.reduceMatcher? p then
      return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 p'.headBeta), proof? := none }
  if isMatch || head.any (simpHeads.contains ·) then
    -- the module's own tables (`tdz`, `importNames`, …) are concrete: unfold data constants
    let p0 ← unfoldTables p
    if p0 != p then
      return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 p0), proof? := none }
    let r ← simpData cfg p
    if r.expr != p then return some (← congrAt e 1 r)
    -- what `simp` cannot decide: a condition without variables, the kernel's
    if let some r ← closedIte? p then return some (← congrAt e 1 r)
    return none
  if let some n := head then
    if cfg.noUnfold.contains n then return none
  match ← unfoldDefinition? p with
  | some p'' => return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 (canonJS p'')), proof? := none }
  | none => return none

/-- Find the outermost `run _ _ _` in `e`. -/
partial def findRun? (e : Expr) : Option Expr :=
  -- a run in progress (`js_run_partial` left it there) before any `run` inside it
  if (e.isAppOfArity ``bindRes 5 || e.isAppOfArity ``catchRes 4 || e.isAppOfArity ``capRes 2) &&
    !e.hasLooseBVars then some e
  else if e.isAppOfArity ``run 4 && !e.hasLooseBVars then some e
  else match e with
    | .app f a => (findRun? f).orElse fun _ => findRun? a
    | .mdata _ b => findRun? b
    | .proj _ _ b => findRun? b
    | _ => none

/-- Step `e` until it is a result (or stuck, or out of fuel). -/
partial def evalLoop (cfg : EvalCfg) (e : Expr) (acc : Simp.Result) (fuel : Nat) (n : Nat := 0) :
    MetaM (Simp.Result × Nat × Bool) := do
  if isResult e then return (acc, n, true)
  if fuel == 0 then return (acc, n, false)
  let r? ← tryCatchRuntimeEx (step cfg e) fun ex => do
    let some r := findRun? e | throw ex
    let r := if r.isAppOfArity ``run 4 then r else (findRun? (r.getArg! 1)).getD r
    let hd := if r.isAppOfArity ``run 4 then (r.getArg! 1).getAppFn else r.getAppFn
    throwError "js_run: step {n} failed at {hd} ({(toString (← ppExpr (if r.isAppOfArity ``run 4 then r.getArg! 1 else r))).take 600}): {ex.toMessageData}"
  match r? with
  | none => return (acc, n, false)
  | some r =>
    let acc ← acc.mkEqTrans r
    evalLoop cfg r.expr acc (fuel - 1) (n + 1)

def mkEvalCfg (extra : Array Syntax) (noUnfold : NameSet) : TacticM EvalCfg := do
  let mut thms ← getSimpTheorems
  let jsThms ← match ← getSimpExtension? `js_simp with
    | some ext => ext.getTheorems
    | none => pure {}
  for stx in extra do
    let e ← elabTerm stx none
    match e.constName? with
    | some n =>
      if (← getEnv).find? n |>.any (·.isDefinition) then
        thms ← thms.addDeclToUnfold n
      else
        thms ← thms.addConst n
    | none => thms ← thms.add (.stx (← mkFreshId) stx) #[] e
  -- the theorem's hypotheses
  for h in ← getLCtx do
    if h.isImplementationDetail then continue
    if ← isProp h.type then
      thms ← thms.add (.fvar h.fvarId) #[] h.toExpr
  let ctx ← Simp.mkContext { maxSteps := 1000000, maxDischargeDepth := 4 } (simpTheorems := #[thms, jsThms])
    (congrTheorems := ← getSimpCongrTheorems)
  let mut simprocs : Simp.SimprocsArray := #[← Simp.getSimprocs]
  if let some ext ← Simp.getSimprocExtension? `js_simp then
    simprocs := simprocs.push (← ext.getSimprocs)
  return { ctx, simprocs, noUnfold }

def defaultOpaque : NameSet := NameSet.empty

/-- Run `js_run` on the main goal: `none` when the run ended (the goal rewritten with its result
and simplified), else the term it is stuck at. With `partial`, a stuck run still rewrites the
goal with the steps taken, so a proof can go on from there (a case split, `js_split`). -/
def jsRunMain (extra : Array Syntax) (fuel : Nat) (stopAt : Bool := false) : TacticM (Option Expr) := withMainContext do
  let cfg := { (← mkEvalCfg extra defaultOpaque) with
    declName := (← Term.getDeclName?).getD `jsRun, closedRuns := js.closedRuns.get (← getOptions) }
  let g ← getMainGoal
  let tgt ← instantiateMVars (← g.getType)
  let some r := findRun? tgt | throwError "js_run: no `run _ _ _` in the goal"
  let t0 ← IO.monoMsNow
  let (res, n, done) ← evalLoop cfg r { expr := r } fuel
  let t1 ← IO.monoMsNow
  trace[js.run] "{n} steps, {t1 - t0} ms"
  unless done || stopAt do
    throwError "js_run: stuck after {n} steps at{indentExpr res.expr}"
  if res.expr != r then
    let heq ← mkExpectedTypeHint (← res.getProof' r) (← mkEq r res.expr)
    let rw ← g.rewrite tgt heq
    let g' ← g.replaceTargetEq rw.eNew rw.eqProof
    replaceMainGoal (g' :: rw.mvarIds)
  unless done do return some res.expr
  -- finish the goal with the data simp set
  let (r?, _) ← simpTarget (← getMainGoal) cfg.ctx cfg.simprocs
  match r? with
  | none => replaceMainGoal []
  | some g'' => replaceMainGoal [g'']
  return none

/-- `js_run [defs, lemmas]`: evaluate the first `run P E h` in the goal to its result and
rewrite the goal with it, then simplify the goal with the data simp set. `defs` are unfolded
where `simp` meets them (the theorem's `Ext`, its scenario's definitions). -/
syntax (name := jsRun) "js_run" (ppSpace num)? (" [" term,* "]")? : tactic

elab_rules : tactic
  | `(tactic| js_run $[$f]? $[ [$ts,*]]?) => do
    discard <| jsRunMain ((ts.map (·.getElems.map (·.raw))).getD #[]) ((f.map (·.getNat)).getD 100000)

initialize registerTraceClass `js.run

end JsLean.Proof
