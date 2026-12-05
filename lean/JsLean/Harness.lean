import Lean.Data.Json
import JsLean.Ops
/-!
# Running translated modules on recorded calls

JSON values in, JSON values out, so recordings (and later Supercov's own capture) drive the Lean
version of a module exactly as they drove the real one.
-/
namespace JsLean
open Lean

partial def ofJson : Json → JS Val
  | .null => return .null
  | .bool b => return .bool b
  | .num n => return .num n.toFloat
  | .str s => return .str (Str.ofString s)
  | .arr xs => do newArray (← xs.mapM ofJson)
  | .obj kvs => do
    let mut props := #[]
    for (k, v) in kvs.toArray do props := props.push (Str.ofString k, ← ofJson v)
    return .ref (← alloc { kind := .plain, props })

partial def toJson (fuel : Nat) (v : Val) : JS Json := do
  if fuel == 0 then unsup "value too deep to print"
  match v with
  | .undef => return .null
  | .null => return .null
  | .bool b => return .bool b
  | .num f =>
    if f.floor == f && f.abs < maxSafe then return .num (JsonNumber.fromInt (if f < 0 then -((-f).toUInt64.toNat : Int) else f.toUInt64.toNat))
    else unsup "printing a non-integer number"
  | .str s => return .str s.toString
  | .ext n => return .str s!"<ext {n}>"
  | .ref a =>
    let o ← load a
    match o.kind with
    | .array => return .arr (← (arrayElems o).mapM (toJson (fuel - 1)))
    | .plain => do
      let mut kvs : List (String × Json) := []
      for (k, x) in o.props do kvs := kvs ++ [(k.toString, ← toJson (fuel - 1) x)]
      return Json.mkObj kvs
    | .error n => return Json.mkObj [("error", .str n.toString)]
    | _ => unsup "printing a built-in object"

/-- An error object allocated outside the monad (for `Ext` implementations). -/
def extThrow (h : Heap) (name msg : String) : Except Abrupt Val × Heap :=
  let o : Obj := { kind := .error (Str.ofString name), props := #[(Str.ofString "message", .str (Str.ofString msg))] }
  (.error (.throw (.ref h.objs.size)), { h with objs := h.objs.push o })

/-- Run a module: initialise it, then call an exported function on arguments. -/
def callExport (init : Nat → JS (Array Val))
    (dispatch : Nat → Array Val → Nat → Val → Array Val → Array Val → JS Val)
    (exports : List (String × (Nat ⊕ Nat))) (fuel : Nat) (name : String) (mkArgs : JS (Array Val)) :
    JS Val := do
  let mod ← init fuel
  match exports.lookup name with
  | some (.inl fid) => dispatch fuel mod fid .undef #[] (← mkArgs)
  | some (.inr slot) => do
    let f ← cellGet (mod[slot]!)
    callVal (dispatch fuel mod) f .undef (← mkArgs)
  | none => unsup s!"no export {name}"

def runJS (ext : Ext) (m : JS α) : Except Abrupt (α × Heap) :=
  let (r, h) := ((m.run ext).run).run {}
  r.map (·, h)

end JsLean
