import JsLean.Node
import JsLean.Methods
import JsLean.Class
/-!
# Translated code's calls and property reads, through the platform models

The core (`Core`, `Builtins`) comes before `JsLean.Node`, which builds on it, so translated code
reaches the platform models through these entry points, which the translator emits:

* `callValP`: a call of an untranslated value (`node:net#isIP`, `global:JSON.parse`) tries
  `Node.platformCall?` before the library's own globals and the caller's `Ext`.
* `constructP`: `new` of an untranslated constructor (`new:global:URL`) likewise, after the
  built-ins the library implements (`Map`, `Set`, errors, `Promise`).
* `callMethodP`: methods of platform objects (`url.searchParams`, `hash.digest`) and of numbers.
* `getPropP` / `builtinGetP` / `getVP`: properties of platform objects.

A `none` from the models means not modelled: the call goes on to `Ext` (a recording), a property
read is `unsup`. Writes to platform objects are `unsup` in the core. Library code that calls
values itself (an array method's callback, a promise reaction) uses the core `callVal`, so an
untranslated function passed as a callback is answered by `Ext`, not by the models.
-/
namespace JsLean

def platformHost? (v : Val) : JS (Option (Ref × Obj)) := do
  match v with
  | .ref a =>
    let o ← load a
    return if o.kind.isHost then some (a, o) else none
  | _ => return none

def callValP (d : Dispatch) (f this : Val) (args : Array Val) : JS Val := do
  if let .ext name := f then
    if let some run := Node.platformCall? name this args then return ← run
  callVal d f this args

def constructP (d : Dispatch) (c : Val) (args : Array Val) : JS Val := do
  if let .ext name := c then
    let builtin := name == "global:Promise" ||
      (name.startsWith "global:" && newBuiltinNames.contains (name.drop 7).toString)
    if !builtin then
      if let some run := Node.platformCall? ("new:" ++ name) .undef args then return ← run
  construct d c args

def getPropP (d : Dispatch) (v : Val) (k : Key) : JS Val := do
  if let some (a, o) ← platformHost? v then
    match Node.platformGet? a o k with
    | some run => return ← run
    | none => unsup s!"property {k.toString} of a platform object"
  getPropD d v k

def getVP (d : Dispatch) (v k : Val) : JS Val := do getPropP d v (← toKey k)

def builtinGetP (d : Dispatch) (v : Val) (k : String) : JS Val := do
  if (← platformHost? v).isSome then return ← getPropP d v (Str.ofString k)
  builtinGetD d v k

def callMethodP (d : Dispatch) (recv : Val) (m : String) (args : Array Val) : JS Val := do
  match recv with
  | .ref _ =>
    if let some (a, o) ← platformHost? recv then
      match Node.platformMethod? a o m args with
      | some run => return ← run
      | none => unsup s!"method {m} of a platform object"
    callMethod d recv m args
  | .num x =>
    match Node.numberMethod? x m args with
    | some run => run
    | none => callMethod d recv m args
  | .ext n => callValP d (.ext (n ++ "." ++ m)) recv args
  | _ => callMethod d recv m args

end JsLean
