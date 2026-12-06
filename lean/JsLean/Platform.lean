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
* `getPropP` / `builtinGetP` / `getVP`: properties of platform objects, and imported values the
  models know (`path.sep` read from a namespace import).
* `importValue`: what an untranslated import is bound to (`node:path#sep` is `"/"`); module
  environments (`standaloneCells`, `linkModules`) bind imports through it.
* `strictEqP` / `seqP` / `sneP` / `leqP` / `lneP`: equality where an import is known not to be a
  primitive (a modelled function, a namespace, a built-in global object), so `f === undefined` is
  `false` instead of `unsup`.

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

/-- An untranslated import's value: the platform's when it models a non-function value, else the
opaque `.ext name`. -/
def importValue (name : String) : Val := (Node.platformValue? name).getD (.ext name)

/-- Resolve an `.ext` that a property read produced (`node:path#*.sep`). -/
def resolveExt : Val → Val
  | .ext n => importValue n
  | v => v

/-- Built-in globals that are objects or functions, never primitives. -/
def globalObjects : List String :=
  ["globalThis", "process", "JSON", "Math", "Reflect", "Intl", "Atomics", "console", "Object",
   "Function", "Array", "String", "Number", "Boolean", "Symbol", "BigInt", "Date", "RegExp",
   "Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError", "URIError",
   "AggregateError", "Promise", "Map", "Set", "WeakMap", "WeakSet", "WeakRef", "Proxy",
   "ArrayBuffer", "SharedArrayBuffer", "DataView", "Uint8Array", "Int8Array", "Uint16Array",
   "Int16Array", "Uint32Array", "Int32Array", "Float32Array", "Float64Array", "BigInt64Array",
   "BigUint64Array", "Uint8ClampedArray", "Buffer", "URL", "URLSearchParams", "TextEncoder",
   "TextDecoder", "AbortController", "AbortSignal", "Headers", "Request", "Response", "fetch",
   "setTimeout", "clearTimeout", "setInterval", "clearInterval", "setImmediate", "clearImmediate",
   "queueMicrotask", "structuredClone", "parseInt", "parseFloat", "isNaN", "isFinite",
   "encodeURIComponent", "decodeURIComponent", "encodeURI", "decodeURI", "EventTarget", "Event"]

/-- Whether an untranslated value is known to be an object or a function: a namespace import
(`<specifier>#*`), a built-in global (not a property of one), or a function the models
implement. Anything else (`process.env.X`, an unknown package's export) may be a primitive. -/
def extNotPrimitive (name : String) : Bool :=
  name.endsWith "#*" ||
  (name.startsWith "global:" && globalObjects.contains (name.drop 7).toString) ||
  (Node.platformCall? name .undef #[]).isSome ||
  (Node.platformCall? name .undef #[.str (Str.ofString "")]).isSome

def isPrimitive : Val → Bool
  | .undef | .null | .bool _ | .num _ | .str _ => true
  | _ => false

/-- `===` that resolves imports the models know and compares an import known not to be a
primitive with a primitive as unequal. Two different untranslated imports, or an import and an
object, stay `unsup` (they may be the same object). -/
def strictEqP (a b : Val) : JS Bool := do
  match resolveExt a, resolveExt b with
  | .ext n, v | v, .ext n =>
    if isPrimitive v && extNotPrimitive n then return false
    strictEq (resolveExt a) (resolveExt b)
  | a, b => strictEq a b

/-- `==`: `f == null` is `false` for an import known not to be a primitive. -/
def looseEqP (a b : Val) : JS Bool := do
  match resolveExt a, resolveExt b with
  | .ext n, v | v, .ext n =>
    if (v matches .undef | .null) && extNotPrimitive n then return false
    looseEq (resolveExt a) (resolveExt b)
  | a, b => looseEq a b

def seqP (a b : Val) : JS Val := return .bool (← strictEqP a b)
def sneP (a b : Val) : JS Val := return .bool !(← strictEqP a b)
def leqP (a b : Val) : JS Val := return .bool (← looseEqP a b)
def lneP (a b : Val) : JS Val := return .bool !(← looseEqP a b)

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
  return resolveExt (← getPropD d v k)

def getVP (d : Dispatch) (v k : Val) : JS Val := do getPropP d v (← toKey k)

def builtinGetP (d : Dispatch) (v : Val) (k : String) : JS Val := do
  if (← platformHost? v).isSome then return ← getPropP d v (Str.ofString k)
  return resolveExt (← builtinGetD d v k)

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
