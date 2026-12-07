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
  ``run_forIn_range'_succ, ``run_forIn_range'_zero,
  ``run_mapM_range'_attach_succ, ``run_mapM_range'_attach_zero, ``run_forIn'_range'_succ, ``run_forIn'_range'_zero]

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

/-- Which constants are data tables (`unfoldTables`), by name: classifying takes `MetaM` work. -/
initialize tableCache : IO.Ref (Std.HashMap Name Bool) ← IO.mkRef {}

/-- `js_run`'s checkpoints: they stay atoms (the kernel reads them, see `readCheckpoints`). -/
initialize checkpointNames : IO.Ref NameSet ← IO.mkRef {}

def isTable (c : Name) : MetaM Bool := do
  if let some b := (← tableCache.get)[c]? then return b
  let b ← do
    if (← checkpointNames.get).contains c then pure false else
    let some info := (← getEnv).find? c | pure false
    if !info.isDefinition || info.levelParams.length > 0 then pure false else
    let t := info.type
    if t.isForall || (← isTypeFormerType t) || (← isClass? t).isSome || t.isProp then pure false else
    pure !(← isProp t)
  tableCache.modify (·.insert c b)
  return b

/-- Unfold constants that name data (not functions, types or instances): a module's tables. -/
def unfoldTables (p : Expr) : MetaM Expr := do
  let mut cs : Array Name := #[]
  for c in p.getUsedConstants do
    if ← isTable c then cs := cs.push c
  if cs.isEmpty then return p
  let mut q := p
  for c in cs do
    let some v := ((← getEnv).find? c).bind (·.value?) | continue
    q := q.replace fun x => if x.isConstOf c then some v else none
  return q

/-- Closed reads of a checkpoint in `e` (`(jsCheckpoint0).extAliases`, a module cell
`(jsCheckpoint0).modules[2]![5]!`), each replaced by its kernel normal form: the smallest closed
terms over a checkpoint that are not heap-sized themselves (the heap, its objects, modules or
globals stay as they are, read only where a program reads one of their elements). -/
def readCheckpoints (e : Expr) : MetaM Expr := do
  let cps ← checkpointNames.get
  if cps.isEmpty then return e
  let hasCp (s : Expr) := (s.find? fun x => x.constName?.any cps.contains).isSome
  unless hasCp e do return e
  let bulk : List Expr := [mkConst ``Heap, mkConst ``Objs, mkApp (mkConst ``Array [0]) (mkConst ``Obj),
    mkApp (mkConst ``Array [0]) (mkApp (mkConst ``Array [0]) (mkConst ``Val)),
    mkApp (mkConst ``Array [0]) (mkApp2 (mkConst ``Prod [0, 0]) (mkConst ``String) (mkConst ``Val))]
  Meta.transform e (pre := fun s => do
    if !hasCp s then return .done s
    if s.hasFVar || s.hasMVar || s.hasLooseBVars || s.isConst || !s.isApp && !s.isProj then return .continue
    let t ← whnfR (← inferType s)
    if bulk.contains t || t.isForall || t.isSort then return .continue
    let r ← kernelNf s 1000000
    return if r == s then .continue else .done r)

/-- `if c then t else e` (or `dite`) whose condition has no variable: the kernel decides `c`, and
the step is the branch (`if_pos` / `if_neg` with `of_decide_eq_true rfl`). -/
def closedIte? (p : Expr) : MetaM (Option Simp.Result) := do
  unless (p.isAppOf ``ite || p.isAppOf ``dite) && p.getAppNumArgs == 5 do return none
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

/-- Time spent per phase of `js_run` (ns), for `trace.js.run`. -/
initialize stepTimes : IO.Ref (Std.HashMap String Nat) ← IO.mkRef {}

def tm {α} (k : String) (m : MetaM α) : MetaM α := do
  let t0 ← IO.monoNanosNow
  try m finally
    let t1 ← IO.monoNanosNow
    stepTimes.modify fun t => t.insert k (t.getD k 0 + (t1 - t0))

/-- `kernelNf` with a cache: a start-up heap repeats subterms (the same prototype, closure or
string in many objects), each normalised once and the result shared, where `kernelNf` would
normalise every occurrence again (it never finished on some programs' start-up). -/
partial def kernelNfShared (e : Expr) : MetaM Expr := do
  let cache ← IO.mkRef (∅ : Std.HashMap Expr Expr)
  let rec go (e : Expr) : MetaM Expr := do
    if let some r := (← cache.get)[e]? then return r
    let r ← do
      if ← isAtom e then pure e else
      let some w ← kernelWhnf? e | pure e
      let f := w.getAppFn
      let some n := f.constName? | pure w
      let some (.ctorInfo ci) := (← getEnv).find? n | pure w
      let args := w.getAppArgs
      let mut out := args
      for i in [ci.numParams:args.size] do
        out := out.set! i (← go args[i]!)
      pure (mkAppN f out)
    cache.modify (·.insert e r)
    return r
  go e

partial def step (cfg : EvalCfg) (e : Expr) : MetaM (Option Simp.Result) := do
  if e.isAppOfArity ``bindRes 5 then
    let r := e.getArg! 2
    if isResult r then
      -- Normalise the value and the heap before continuing with them.
      let rn ← tm "simpResult" (simpData cfg r)
      if rn.expr != r then return some (← tm "congr" (congrAt e 2 rn))
      for thm in [``bindRes_ok, ``bindRes_error] do
        if let some res ← tm "lemmas" (rewriteHead? cfg thm e) then
          return some { res with expr := res.expr.headBeta }
      return none
    let some rr ← step cfg r | return none
    return some (← tm "congr" (congrAt e 2 rr))
  if e.isAppOfArity ``capRes 2 then
    let r := e.getArg! 1
    if isResult r then
      if let some res ← tm "lemmas" (rewriteHead? cfg ``capRes_result e) then return some res
      return none
    let some rr ← step cfg r | return none
    return some (← tm "congr" (congrAt e 1 rr))
  if e.isAppOfArity ``catchRes 4 then
    let r := e.getArg! 1
    if isResult r then
      let rn ← tm "simpResult" (simpData cfg r)
      if rn.expr != r then return some (← tm "congr" (congrAt e 1 rn))
      for thm in [``catchRes_ok, ``catchRes_error] do
        if let some res ← tm "lemmas" (rewriteHead? cfg thm e) then return some res
      return none
    let some rr ← step cfg r | return none
    return some (← tm "congr" (congrAt e 1 rr))
  unless e.isAppOfArity ``run 4 do return none
  -- a closed run (start-up: modules, a test's registration) is the kernel's to evaluate whole;
  -- the heap it leaves becomes a checkpoint, an auxiliary definition `simp` treats as an atom
  -- (the kernel unfolds it to read it)
  if cfg.closedRuns && !e.hasFVar && !e.hasMVar then
    let r ← tm "closedRun" (kernelNfShared e)
    if isResult r then
      let st := r.getArg! 2
      let h := st.getArg! 3
      let r ← if h.approxDepth < 8 then pure r else do
        let mut k := 0
        while (← getEnv).contains (cfg.declName.str s!"jsCheckpoint{k}") do k := k + 1
        let c ← tm "checkpoint" <| mkAuxDefinition (cfg.declName.str s!"jsCheckpoint{k}") (mkConst ``Heap) h (compile := false)
        setReducibilityStatus c.constName! .irreducible
        checkpointNames.modify (·.insert c.constName!)
        pure (mkAppN r.getAppFn (r.getAppArgs.set! 2 (mkAppN st.getAppFn (st.getAppArgs.set! 3 c))))
      return some { expr := r, proof? := some (← mkExpectedTypeHint (← mkEqRefl r) (← mkEq e r)) }
  let p := e.getArg! 1
  -- where nothing else steps: a field of a checkpoint (`(jsCheckpoint0).extAliases`, read after
  -- `get`) is closed, the kernel reads it
  let readFields : Expr → MetaM (Option Simp.Result) := fun p => do
    let pc ← tm "readCheckpoints" (readCheckpoints p)
    if pc != p then
      return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 pc), proof? := none }
    return none
  -- a program that is already a state function (`fun E h => …`, a definition unfolded through
  -- `StateT`): applied to the run's `Ext` and heap, definitionally
  if p.isLambda then
    let r ← whnfCore (mkApp2 p (e.getArg! 2) (e.getArg! 3))
    if isResult r then return some { expr := r, proof? := none }
  -- a loop over a range whose length is not yet a literal (`(h.tree).size`, an array's size):
  -- its value, so that the loop steps one iteration at a time
  if p.isAppOfArity ``forIn 8 && (p.getArg! 5).isAppOfArity ``List.range' 3 then
    let rg := p.getArg! 5
    let n := rg.getArg! 1
    if n.rawNatLit?.isNone && (← evalNat n).isNone then
      let n' ← if !n.hasFVar && !n.hasMVar then kernelNf n 4 else withDefault (whnf n)
      if let some k := n'.rawNatLit? <|> (← evalNat n') then
        let rg' := mkAppN rg.getAppFn (rg.getAppArgs.set! 1 (mkNatLit k))
        return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 (mkAppN p.getAppFn (p.getAppArgs.set! 5 rg'))),
                      proof? := none }
  -- the stepping lemmas first: most steps are a `bind`, `pure`, `get` at the head already, and
  -- `whnfCore` of a large program (its `have`s instantiated) costs more than trying them
  for thm in runLemmas ++ jsStepExt.getState (← getEnv) do
    if let some res ← tm "lemmas" (rewriteHead? cfg thm e) then return some res
  -- a match on a heap read (`match h.get? a with …` in `load`): its discriminants by the kernel,
  -- which reads the checkpoint's object tree directly (`whnfCore` takes seconds there)
  if cfg.closedRuns then
    if let some mi ← match p.getAppFn.constName? with
        | some n => getMatcherInfo? n
        | none => pure none then
      let args := p.getAppArgs
      let mut args' := args
      for k in [0:mi.numDiscrs] do
        let i := mi.getFirstDiscrPos + k
        let d := args[i]!
        if d.getAppFn.isConst && (← isConstructorApp d) then continue
        if let some d' ← tm "discr" (kernelWhnf? d) then
          if (← isConstructorApp d') then args' := args'.set! i d'
      if args' != args then
        return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 (mkAppN p.getAppFn args')), proof? := none }
  let p' := canonJS (← tm "whnfCore" (whnfCore p))
  if p' != p then
    return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 p'), proof? := none }
  for hyp in ← tm "hypSteps" hypSteps do
    if let some res ← rewriteHeadWith? cfg hyp e then return some res
  let head := p.getAppFn.constName?
  let isMatch ← match head with
    | some n => pure (← getMatcherInfo? n).isSome
    | none => pure false
  if isMatch then
    -- a match on constructors: its branch, definitionally (no equation lemmas needed)
    if let .reduced p' ← tm "matcher" (Meta.reduceMatcher? p) then
      return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 p'.headBeta), proof? := none }
  if isMatch || head.any (simpHeads.contains ·) then
    -- the module's own tables (`tdz`, `importNames`, …) are concrete: unfold data constants
    let p0 ← tm "unfoldTables" (unfoldTables p)
    if p0 != p then
      return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 p0), proof? := none }
    let r ← tm "simpProgram" (simpData cfg p)
    if r.expr != p then return some (← tm "congr" (congrAt e 1 r))
    -- what `simp` cannot decide: a condition without variables, the kernel's
    if let some r ← tm "closedIte" (closedIte? p) then return some (← tm "congr" (congrAt e 1 r))
    return ← readFields p
  if let some n := head then
    if cfg.noUnfold.contains n then return none
  match ← tm "unfold" (unfoldDefinition? p) with
  | none => readFields p
  | some p'' => return some { expr := mkAppN e.getAppFn (e.getAppArgs.set! 1 (canonJS p'')), proof? := none }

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
  let (res, n, done) ← tm "loop" (evalLoop cfg r { expr := r } fuel)
  let t1 ← IO.monoMsNow
  trace[js.run] "{n} steps, {t1 - t0} ms"
  let times ← stepTimes.get
  trace[js.run] "phases (ms): {times.toList.map fun (k, v) => (k, v / 1000000)}"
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
