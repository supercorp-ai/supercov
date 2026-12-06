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
* Module environments (`standaloneCells`, `linkModules`, given `Node.platformValue?`) bind
  imports the models know to their values (`node:path#sep` is `"/"`) and record each import's
  platform name (`platformName`): recordings call `import * as path from "node:path"`
  `node:path#path`, the models `node:path#*`.
* Environment facts (`process.platform`, `process.env.X`, `process.cwd()`, …) are asked of the
  caller's `Ext` as `env:<path>` (`envFact?`); it answers from the recording's environment.
* `typeOfP`: `typeof` of imports known to be namespaces or functions.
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

/-- The name the platform models know an untranslated value by: an import's
`<specifier>#<local>` prefix becomes `<specifier>#<imported>` (`node:path#path.join` from
`import * as path` is `node:path#*.join`). Recordings keep the local name. -/
def platformName (n : String) : JS String := do
  for (l, c) in (← get).extAliases do
    if n == l then return c
    if n.startsWith (l ++ ".") then return c ++ (n.drop l.length).toString
  return n

/-- Ask the caller's `Ext` directly. -/
def callExt (name : String) (this : Val) (args : Array Val) : JS Val := do
  let ext ← read
  let (r, h') := ext name this args (← get)
  set h'
  match r with
  | .ok v => return v
  | .error e => throw e

/-- Facts about the environment the code ran in, which the caller's `Ext` answers as
`env:<path>` (`env:process.platform`, `env:process.env.HOME`). `process.env` and
`process.versions` themselves stay untranslated values, so each variable read is its own fact. -/
def envFact? (name : String) : Option String :=
  -- a module's own URL (`import.meta.url`): where the program was installed
  if name.endsWith "#import.meta.url" then some ("env:" ++ name) else
  if !name.startsWith "global:process." then none else
  let p := (name.drop 7).toString
  if ["process.platform", "process.arch", "process.version", "process.pid"].contains p ||
      p.startsWith "process.env." || p.startsWith "process.versions." then
    some ("env:" ++ p)
  else none

/-- Resolve an `.ext` that a property read produced: an environment fact (`process.platform`),
or a value the models know (`os.EOL` from `import os from "node:os"`). -/
def resolveExt (v : Val) : JS Val := do
  match v with
  | .ext n =>
    let name ← platformName n
    if let some fact := envFact? name then return ← callExt fact .undef #[]
    return (Node.platformValue? name).getD v
  | _ => return v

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
def extNotPrimitive (ext : String) : JS Bool := do
  let name ← platformName ext
  return name.endsWith "#*" || name == "global:process.env" || name == "global:process.versions" ||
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
  let a ← resolveExt a
  let b ← resolveExt b
  match a, b with
  | .ext n, v | v, .ext n =>
    if isPrimitive v && (← extNotPrimitive n) then return false
    strictEq a b
  | _, _ => strictEq a b

/-- `==`: `f == null` is `false` for an import known not to be a primitive. -/
def looseEqP (a b : Val) : JS Bool := do
  let a ← resolveExt a
  let b ← resolveExt b
  match a, b with
  | .ext n, v | v, .ext n =>
    if (v matches .undef | .null) && (← extNotPrimitive n) then return false
    looseEq a b
  | _, _ => looseEq a b

/-- Built-in globals that are objects, not functions. -/
def globalNonFunctions : List String :=
  ["globalThis", "process", "JSON", "Math", "Reflect", "Intl", "Atomics", "console"]

/-- `typeof` that knows imports the models know: a namespace is `"object"`, a modelled function
or a built-in constructor `"function"`. Others stay `unsup`. -/
def typeOfP (v : Val) : JS Val := do
  match ← resolveExt v with
  | .ext n =>
    let name ← platformName n
    let g := if name.startsWith "global:" then some (name.drop 7).toString else none
    if name.endsWith "#*" || g.any globalNonFunctions.contains ||
        name == "global:process.env" || name == "global:process.versions" then
      return .str (Str.ofString "object")
    if ← extNotPrimitive n then return .str (Str.ofString "function")
    typeOf (.ext n)
  | v => typeOf v

def seqP (a b : Val) : JS Val := return .bool (← strictEqP a b)
def sneP (a b : Val) : JS Val := return .bool !(← strictEqP a b)
def leqP (a b : Val) : JS Val := return .bool (← looseEqP a b)
def lneP (a b : Val) : JS Val := return .bool !(← looseEqP a b)

def callValP (d : Dispatch) (f this : Val) (args : Array Val) : JS Val := do
  if let .ext name := f then
    let name ← platformName name
    if name == "global:process.cwd" then return ← callExt "env:process.cwd()" .undef #[]
    if let some run := Node.platformCall? name this args then return ← run
  callVal d f this args

def constructP (d : Dispatch) (c : Val) (args : Array Val) : JS Val := do
  if let .ext name := c then
    let builtin := name == "global:Promise" ||
      (name.startsWith "global:" && newBuiltinNames.contains (name.drop 7).toString)
    if !builtin then
      if let some run := Node.platformCall? ("new:" ++ (← platformName name)) .undef args then
        return ← run
  construct d c args

def getPropP (d : Dispatch) (v : Val) (k : Key) : JS Val := do
  if let some (a, o) ← platformHost? v then
    match Node.platformGet? a o k with
    | some run => return ← run
    | none => unsup s!"property {k.toString} of a platform object"
  resolveExt (← getPropD d v k)

def getVP (d : Dispatch) (v k : Val) : JS Val := do getPropP d v (← toKey k)

def builtinGetP (d : Dispatch) (v : Val) (k : String) : JS Val := do
  if (← platformHost? v).isSome then return ← getPropP d v (Str.ofString k)
  resolveExt (← builtinGetD d v k)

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
