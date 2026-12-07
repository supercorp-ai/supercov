import JsLean.Proof.Attr
/-!
# Closed facts, decided by the kernel

A translated run is concrete except for the user data a theorem quantifies over, so most
decisions it takes (`"log.info".startsWith "global:"`, `Str.ofString "a" == Str.ofString "b"`,
`(0 : Nat).toFloat == 0`) are about closed terms. `jsGround` evaluates a closed `Bool` or
decidable proposition with the kernel's own reduction (`Kernel.whnf`), so the answer is the one
the kernel will accept when it checks the proof term (`Eq.refl`/`of_decide_eq_true`).
Nothing is evaluated by compiled code: no axioms.
-/
namespace JsLean.Proof
open Lean Meta Simp

/-- Kernel weak-head normal form of a term (free variables allowed: user data the theorem
quantifies over stays symbolic); `none` if it has metavariables or the kernel fails. -/
def kernelWhnf? (e : Expr) : MetaM (Option Expr) := do
  let e ← instantiateMVars e
  if e.hasMVar || e.hasLooseBVars then return none
  match Kernel.whnf (← getEnv) (← getLCtx) e with
  | .ok r => return some r
  | .error _ => return none

def boolLit? (e : Expr) : Option Bool :=
  if e.isConstOf ``Bool.true then some true else if e.isConstOf ``Bool.false then some false else none

/-- Decide a closed `Bool` term by kernel reduction. -/
def groundBool (e : Expr) : SimpM Step := do
  if (boolLit? e).isSome then return .continue
  if e.hasMVar then return .continue
  let some r ← kernelWhnf? e | return .continue
  let some b := boolLit? r | return .continue
  let rhs := toExpr b
  return .done { expr := rhs, proof? := some (← mkExpectedTypeHint (← mkEqRefl rhs) (← mkEq e rhs)) }

/-- Decide a closed decidable proposition by kernel reduction of its `decide`. -/
def groundProp (e : Expr) : SimpM Step := do
  if e.isConstOf ``True || e.isConstOf ``False then return .continue
  if e.hasMVar then return .continue
  let some inst ← (try synthInstance? (mkApp (mkConst ``Decidable) e) catch _ => pure none) | return .continue
  let d := mkApp2 (mkConst ``Decidable.decide) e inst
  let some r ← kernelWhnf? d | return .continue
  match boolLit? r with
  | some true =>
    let h := mkApp3 (mkConst ``of_decide_eq_true) e inst (mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Bool) (mkConst ``Bool.true))
    return .done { expr := mkConst ``True, proof? := some (mkApp2 (mkConst ``eq_true) e h) }
  | some false =>
    let h := mkApp3 (mkConst ``of_decide_eq_false) e inst (mkApp2 (mkConst ``Eq.refl [1]) (mkConst ``Bool) (mkConst ``Bool.false))
    return .done { expr := mkConst ``False, proof? := some (mkApp2 (mkConst ``eq_false) e h) }
  | none => return .continue

/-- Table lookups of the library and the platform models (by name, by method, …): evaluated
by the kernel to their head constructor (`none`, `some …`), user data or not. -/
def groundHeads : List Name := [`JsLean.Node.platformValue?, `JsLean.Node.platformCall?,
  `JsLean.Node.platformMethod?, `JsLean.Node.platformGet?, `JsLean.Node.numberMethod?,
  `JsLean.Node.splitName, `JsLean.Node.moduleCall?, `JsLean.pureGlobal?, `JsLean.promiseGlobal?,
  `JsLean.envFact?, `JsLean.arrayElems, `JsLean.arg, `JsLean.keyOfNat, `JsLean.Heap.get?]

/-- Atoms of kernel normalisation: string literals stay `Str.ofString "…"` (so hypotheses about
them still match), numbers stay as written, user data stays a variable. -/
def isAtom (e : Expr) : MetaM Bool := do
  if e.isFVar || e.isAppOf `JsLean.Str.ofString || e.isLit then return true
  let ty ← inferType e
  -- a proof (a `Char`'s validity, a `Fin`'s bound) is left as it is: normalising it is
  -- unbounded work the result never needs (`Char.ofNat 105` never finished)
  if ← isProp ty then return true
  let t ← whnf ty
  return t.isConstOf ``Float || t.isSort || t.isForall

/-- Kernel normal form of data: weak-head normalise, then the fields of the constructor reached,
down to atoms and functions (`fuel` bounds the depth). -/
partial def kernelNf (e : Expr) (fuel : Nat := 64) : MetaM Expr := do
  if fuel == 0 || (← isAtom e) then return e
  let some r ← kernelWhnf? e | return e
  let f := r.getAppFn
  let some n := f.constName? | return r
  let some (.ctorInfo ci) := (← getEnv).find? n | return r
  let args := r.getAppArgs
  let mut out := args
  for i in [ci.numParams:args.size] do
    out := out.set! i (← kernelNf args[i]! (fuel - 1))
  return mkAppN f out

/-- Heads that return data (not programs): normalised through their constructor fields. Program
returning lookups only go to their head constructor, so the program stays as the library wrote it. -/
def dataHeads : List Name := [`JsLean.Node.platformValue?, `JsLean.Node.splitName,
  `JsLean.envFact?, `JsLean.arrayElems, `JsLean.arg, `JsLean.keyOfNat, `JsLean.Heap.get?]

def groundHead (e : Expr) : SimpM Step := do
  let r ← if dataHeads.contains e.getAppFn.constName! then kernelNf e
    else pure ((← kernelWhnf? e).getD e)
  unless r.getAppFn.isConst do return .continue
  let some (.ctorInfo _) := (← getEnv).find? r.getAppFn.constName! | return .continue
  if r == e then return .continue
  return .visit { expr := r, proof? := some (← mkExpectedTypeHint (← mkEqRefl r) (← mkEq e r)) }

/-- Closed `Bool` terms and decidable propositions, decided by the kernel; table lookups
evaluated to their head constructor. -/
simproc ↓ [js_simp] jsGround (_) := fun e => do
  if let some n := e.getAppFn.constName? then
    if groundHeads.contains n then return ← groundHead e
  let ty ← inferType e
  if ty.isConstOf ``Bool then groundBool e
  else if ty.isProp then groundProp e
  else return .continue

end JsLean.Proof
