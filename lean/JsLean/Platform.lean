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
def canonName (n : String) : JS String := do
  for (l, c) in (← get).extAliases do
    if n == l then return c
    if n.startsWith (l ++ ".") then return c ++ (n.drop l.length).toString
  return n

def platformName (n : String) : JS String := do
  let n ← canonName n
  -- The shims reach the models of a module they replace as `lean:model/<module>`.
  if n.startsWith "lean:model/" then return "node:" ++ (n.drop 11).toString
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

/-! ## Globals the platform shims define

A program run with the platform shims (`lean/shims`: `node:events`, `node:http`, `node:test`, …)
defines its globals (`process`, `fetch`, `Date.now`) through `lean:prim#defineGlobal`. Reads and
calls of an untranslated global (`.ext "global:process.env.HOME"`) look the longest defined
prefix up first, then go on to its properties. Without shims nothing is defined, and globals are
the recordings' and the models' as before. -/

/-- Property reads of a shim global's members. Getters on them are not modelled. -/
def noGetters : Dispatch := fun _ _ _ _ => unsup "a getter on a platform global"

/-- `s.splitOn` a one-character separator, by structural recursion on the characters: the
kernel cannot run `String.splitOn`'s loop (well-founded recursion over byte positions), and a
theorem's run decides these splits by evaluation. -/
def splitCharL (c : Char) : List Char → List (List Char)
  | [] => [[]]
  | x :: xs => match x == c, splitCharL c xs with
    | true, r => [] :: r
    | false, h :: t => (x :: h) :: t
    | false, [] => [[x]]

def splitChar (s : String) (c : Char) : List String := (splitCharL c s.toList).map String.ofList

/-- A defined global for a dotted name: the value, and the receiver it was read from. -/
def definedGlobal? (path : String) : JS (Option (Val × Val)) := do
  let gs := (← get).globals
  if gs.isEmpty then return none
  let parts := splitChar path '.'
  for n in (List.range parts.length).reverse do
    let head := ".".intercalate (parts.take (n + 1))
    if let some (_, v) := gs.find? (·.1 == head) then
      let mut cur := v
      let mut recv := Val.undef
      for k in parts.drop (n + 1) do
        recv := cur
        cur ← getPropD noGetters cur (Str.ofString k)
      return some (cur, recv)
  return none

/-- A module mock the test runner registered (`t.mock.module`): an untranslated import
`<specifier>#<export>.<path>` read through the registry entry `mock:<specifier>#<export>` (a
`node:` prefix dropped, as Node resolves both forms to one built-in). Resolved on each read, so
a mock registered after the importer was evaluated still applies. -/
def mockedExt? (n : String) : JS (Option (Val × Val)) := do
  let gs := (← get).globals
  if gs.isEmpty then return none
  match splitChar (← canonName n) '#' with
  | [spec, rest] =>
    let spec := if spec.startsWith "node:" then (spec.drop 5).toString else spec
    let parts := splitChar rest '.'
    let ex := parts.headD ""
    -- Unmocked: the shim's own module, when a mocked specifier stayed unlinked (`real:<spec>`).
    let some v ← (match gs.find? (·.1 == s!"mock:{spec}#{ex}") with
      | some (_, v) => pure (some v)
      | none => match gs.find? (·.1 == s!"real:{spec}") with
        | some (_, ns) => do
          if ex == "*" then return some ns
          let v ← getPropD noGetters ns (Str.ofString ex)
          pure (if v matches .undef then none else some v)
        | none => pure none) | return none
    let mut cur := v
    let mut recv := Val.undef
    for k in parts.drop 1 do
      recv := cur
      cur ← getPropD noGetters cur (Str.ofString k)
    return some (cur, recv)
  | _ => return none

/-- Resolve an `.ext` that a property read produced: a global the shims define, an environment
fact (`process.platform`), or a value the models know (`os.EOL` from `import os from "node:os"`). -/
def resolveExt (v : Val) : JS Val := do
  match v with
  | .ext n =>
    if let some (x, _) ← mockedExt? n then return x
    -- `import.meta.url`: the module's file under the project root the embedder names.
    if n.endsWith "#import.meta.url" then
      -- the name less the suffix, by list operations (the kernel cannot run `splitOn`'s loop)
      let path := String.ofList (n.toList.take (n.length - "#import.meta.url".length))
      match ← callExt "env:project.root" .undef #[] with
      | .str root => return .str (Str.ofString s!"file://{root.toString}/{path}")
      | _ => unsup "import.meta.url without a project root"
    let name ← platformName n
    if name.startsWith "global:" then
      if let some (x, _) ← definedGlobal? (name.drop 7).toString then return x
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

/-- `typeof x` of a name no scope binds: a global the shims define, else `typeOfGlobal`. -/
def typeOfGlobalP (name : String) : JS Val := do
  if let some (v, _) ← definedGlobal? name then return ← typeOfP v
  if name == "undefined" then return ← typeOfGlobal name
  typeOfP (.ext ("global:" ++ name))

def seqP (a b : Val) : JS Val := return .bool (← strictEqP a b)
def sneP (a b : Val) : JS Val := return .bool !(← strictEqP a b)
def leqP (a b : Val) : JS Val := return .bool (← looseEqP a b)
def lneP (a b : Val) : JS Val := return .bool !(← looseEqP a b)

/-! ## Timers and the virtual clock -/

/-- Node's timer delay: a number from 1 to 2³¹−1 ms, anything else 1. -/
def timerDelay (v : Val) : JS Nat := do
  let f ← match v with
    | .undef => pure 0
    | _ => toNum v
  if f.isNaN || f < 1 || f > 2147483647 then return 1
  return f.floor.toUInt64.toNat

/-- Queue a macrotask; returns its id. -/
def schedule (fn : Val) (delay : Nat) (args : Array Val) (every : Option Nat := none) : JS Nat := do
  let h ← get
  let id := h.nextTimer
  set { h with nextTimer := id + 1,
               timers := h.timers.push { id, due := h.clock + delay, seq := id, fn, args, every } }
  return id

def timerObject (cls : String) (id : Nat) : JS Val :=
  return .ref (← alloc { kind := .native ("host:" ++ cls) #[.num id.toFloat], props := #[] })

/-- The timer a `clearTimeout` argument names: a `Timeout`/`Immediate` object or its id. -/
def timerId? (v : Val) : JS (Option Nat) := do
  match v with
  | .num f => return some f.toUInt64.toNat
  | .ref a =>
    match (← load a).kind with
    | .native "host:Timeout" #[.num f] | .native "host:Immediate" #[.num f] =>
      return some f.toUInt64.toNat
    | _ => return none
  | _ => return none

def clearTimer (v : Val) : JS Unit := do
  if let some id ← timerId? v then
    modify fun h => { h with timers := h.timers.filter (·.id != id) }

def setRef (id : Nat) (r : Bool) : JS Unit :=
  modify fun h => { h with timers := h.timers.map fun t => if t.id == id then { t with refd := r } else t }

/-- Whether `loopPrim?` may answer `name`: a closed test, so evaluating a call to anything else
(in a proof, too) never unfolds the event loop's primitives. -/
def isLoopPrim (name : String) : Bool :=
  name.startsWith "lean:prim#" ||
    ["global:setTimeout", "global:setInterval", "global:setImmediate", "global:clearTimeout",
     "global:clearInterval", "global:clearImmediate", "global:queueMicrotask"].contains name

/-- The timer and loop primitives: `setTimeout` and friends, `queueMicrotask`, and the shims'
`lean:prim#…` functions. `none`: not one of them. -/
def loopPrim? (d : Dispatch) (name : String) (args : Array Val) : Option (JS Val) :=
  let a0 := args[0]?.getD .undef
  -- The shims reach the timer functions as `lean:prim#setTimeout` where their own names shadow them.
  let name := if name.startsWith "lean:prim#" &&
      ["setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval",
       "clearImmediate", "queueMicrotask"].contains (name.drop 10).toString
    then "global:" ++ (name.drop 10).toString else name
  let fnArg : JS Val := do
    if ← isCallable a0 then pure a0 else typeError "The \"callback\" argument must be of type function"
  match name with
  | "global:setTimeout" => some do
    let f ← fnArg
    timerObject "Timeout" (← schedule f (← timerDelay (args[1]?.getD .undef)) (args.extract 2 args.size))
  | "global:setInterval" => some do
    let f ← fnArg
    let ms ← timerDelay (args[1]?.getD .undef)
    timerObject "Timeout" (← schedule f ms (args.extract 2 args.size) (some ms))
  | "global:setImmediate" => some do
    let f ← fnArg
    timerObject "Immediate" (← schedule f 0 (args.extract 1 args.size))
  | "global:clearTimeout" | "global:clearInterval" | "global:clearImmediate" => some do
    clearTimer a0; return .undef
  | "global:queueMicrotask" => some do
    enqueue (.reaction (.fn (← fnArg)) .undef false none)
    return .undef
  -- The shims' primitives.
  | "lean:prim#defineGlobal" => some do
    let name ← toStr a0
    let v := args[1]?.getD .undef
    -- `undefined` removes the definition.
    modify fun h =>
      let gs := h.globals.filter (·.1 != name.toString)
      { h with globals := if v matches .undef then gs else gs.push (name.toString, v) }
    return .undef
  | "lean:prim#getGlobal" => some do
    let name ← toStr a0
    return (((← get).globals.find? (·.1 == name.toString)).map (·.2)).getD .undef
  | "lean:prim#now" => some do return .num (← get).clock.toFloat
  | "lean:prim#env" => some do callExt ("env:process." ++ (← toStr a0).toString) .undef #[]
  -- A file's text as the embedder snapshotted it (`env:file:<absolute path>`), else undefined.
  | "lean:prim#readFile" => some do
    let name := "env:file:" ++ (← toStr a0).toString
    tryCatch (callExt name .undef #[]) fun e => match e with
      | .unsup _ => pure .undef
      | e => throw e
  | "lean:prim#post" => some do
    let f ← fnArg
    discard (schedule f 0 (args.extract 1 args.size))
    return .undef
  | "lean:prim#takeUncaught" => some do
    let h ← get
    set { h with uncaught := #[] }
    newArray h.uncaught
  | "lean:prim#pendingTimers" => some do
    return .num ((← get).timers.filter (·.refd)).size.toFloat
  -- A shim reaching what it does not model: the run is outside the model.
  | "lean:prim#outside" => some do unsup (← toStr (args.getD 0 .undef)).toString
  | _ => none
  where discard {α} (m : JS α) : JS Unit := do let _ ← m

/-- Methods of `Timeout` and `Immediate` objects. -/
def timerMethod? (a : Ref) (id : Nat) (m : String) : Option (JS Val) :=
  match m with
  | "ref" => some do setRef id true; return .ref a
  | "unref" => some do setRef id false; return .ref a
  | "hasRef" => some do return .bool (((← get).timers.find? (·.id == id)).any (·.refd))
  | "refresh" => some do
    modify fun h =>
      let timers := h.timers.map fun t =>
        if t.id == id then { t with due := h.clock + (t.every.getD (t.due - h.clock)), seq := h.nextTimer }
        else t
      { h with timers, nextTimer := h.nextTimer + 1 }
    return .ref a
  | "close" => some do clearTimer (.num id.toFloat); return .ref a
  | _ => none

/-! ## Buffer methods the event-loop shims and their callers need

`subarray` and `slice` copy (the model has no shared backing store): a write through the view
does not reach the parent. -/

/-- A relative index into `n` elements (`start`/`end` of `subarray`, `copy`). -/
def relIndex (v : Val) (n dflt : Nat) : JS Nat := do
  match v with
  | .undef => return dflt
  | v =>
    let f ← toNum v
    if f.isNaN then return 0
    let i : Int := if f.isInf then (if f > 0 then n else -(n : Int)) else
      (if f < 0 then -((-f).floor.toUInt64.toNat : Int) else (f.floor.toUInt64.toNat : Int))
    let r := if i < 0 then (n : Int) + i else i
    return (if r < 0 then 0 else if r > n then n else r.toNat)

def bytesIndexOf (b pat : Array UInt8) (from_ : Nat) : Int := Id.run do
  if pat.isEmpty then return (if from_ ≤ b.size then from_ else b.size)
  if pat.size > b.size then return -1
  for i in [from_:b.size - pat.size + 1] do
    if (List.range pat.size).all (fun j => b[i + j]! == pat[j]!) then return i
  return -1

def bufferExtra? (a : Ref) (b : Array UInt8) (m : String) (args : Array Val) : Option (JS Val) :=
  let a0 := args.getD 0 .undef
  match m with
  | "indexOf" | "includes" => some do
    let pat ← match a0 with
      | .num f => pure #[(f.toUInt64.toNat % 256).toUInt8]
      | .str s => pure (Node.utf8Encode s)
      | v => do
        match ← Node.bytesOf? v with
        | some p => pure p
        | none => unsup "Buffer.indexOf of this value"
    let from_ ← relIndex (args.getD 1 .undef) b.size 0
    let i := bytesIndexOf b pat from_
    return if m == "includes" then .bool (i ≥ 0) else .num (Float.ofInt i)
  | "subarray" | "slice" => some do
    let st ← relIndex a0 b.size 0
    let en ← relIndex (args.getD 1 .undef) b.size b.size
    Node.newBuffer (if en ≤ st then #[] else b.extract st en)
  | "readUInt8" | "readUint8" => some do
    let i ← relIndex a0 b.size 0
    match b[i]? with
    | some x => return .num x.toNat.toFloat
    | none => Node.nodeError "RangeError" "ERR_OUT_OF_RANGE" "The value of \"offset\" is out of range."
  | "copy" => some do
    let .ref t := a0 | Node.argType "target"
    let some tb ← Node.bytesOf? a0 | Node.argType "target"
    let ts ← relIndex (args.getD 1 .undef) tb.size 0
    let ss ← relIndex (args.getD 2 .undef) b.size 0
    let se ← relIndex (args.getD 3 .undef) b.size b.size
    let src := if se ≤ ss then #[] else b.extract ss se
    let n := min src.size (tb.size - ts)
    let mut out := tb
    for j in [0:n] do out := out.set! (ts + j) src[j]!
    let _ := a
    Node.hostSet t #[.str (Node.strOfBytes out)]
    return .num n.toFloat
  | _ => none

def callValP (d : Dispatch) (f this : Val) (args : Array Val) : JS Val := do
  if let .ext name := f then
    if let some (g, recv) ← mockedExt? name then
      return ← callVal d g (if this matches .undef then recv else this) args
    let name ← platformName name
    if name.startsWith "global:" then
      if let some (g, recv) ← definedGlobal? (name.drop 7).toString then
        return ← callVal d g (if this matches .undef then recv else this) args
    if isLoopPrim name then
      if let some run := loopPrim? d name args then return ← run
    if name == "global:process.cwd" then return ← callExt "env:process.cwd()" .undef #[]
    -- `path.resolve` of relative paths resolves against the working directory, as Node does.
    if (name == "node:path#resolve" || name.endsWith ".resolve" && name.startsWith "node:path#") &&
        args.all (· matches .str _) &&
        !args.any (fun a => match a with | .str p => p.size > 0 && p[0]! == '/'.toNat.toUInt16 | _ => false) then
      let cwd ← callExt "env:process.cwd()" .undef #[]
      if let some run := Node.platformCall? name this (#[cwd] ++ args) then return ← run
    if name == "global:JSON.stringify" && args.size > 1 then return ← jsonStringifyWith d args
    -- `Error(msg, { cause })` called without `new` makes an error all the same.
    if ["global:Error", "global:TypeError", "global:RangeError", "global:SyntaxError",
        "global:ReferenceError"].contains name then
      return ← construct d (.ext name) args
    -- Randomness the shims make deterministic (`crypto.randomUUID`, a counter).
    if name == "node:crypto#randomUUID" || name == "crypto#randomUUID" then
      if let some (g, _) ← definedGlobal? "crypto.randomUUID" then return ← callVal d g .undef args
    if name == "node:crypto#randomInt" || name == "crypto#randomInt" || name == "node:crypto#*.randomInt" then
      if let some (g, _) ← definedGlobal? "crypto.randomInt" then return ← callVal d g .undef args
    if name == "global:Buffer.allocUnsafe" || name == "global:Buffer.allocUnsafeSlow" then
      if let some run := Node.platformCall? "global:Buffer.alloc" this #[args.getD 0 .undef] then return ← run
    if let some run := Node.platformCall? name this args then return ← run
  callVal d f this args

def constructP (d : Dispatch) (c : Val) (args : Array Val) : JS Val := do
  if let .ext name := c then
    if let some (g, _) ← mockedExt? name then return ← construct d g args
    if name.startsWith "global:" then
      if let some (g, _) ← definedGlobal? (name.drop 7).toString then return ← construct d g args
    -- `new RegExp(pattern, flags)`: a pattern string is the source as a literal writes it; a
    -- regex pattern gives its source (and its flags when none are given).
    if name == "global:RegExp" then
      let flags ← match arg args 1 with
        | .undef => pure none
        | v => some <$> toStr v
      match arg args 0 with
      | .ref a =>
        if let .regex src fl := (← load a).kind then
          return ← regexNew src ((flags.map (·.toString)).getD fl)
      | _ => pure ()
      let src ← match arg args 0 with
        | .undef => pure "(?:)"
        | v => do pure (← toStr v).toString
      return ← regexNew src ((flags.map (·.toString)).getD "")
    let builtin := name == "global:Promise" ||
      (name.startsWith "global:" && newBuiltinNames.contains (name.drop 7).toString)
    if !builtin then
      if let some run := Node.platformCall? ("new:" ++ (← platformName name)) .undef args then
        return ← run
  construct d c args

/-- A regex's `source` and flag getters (`r.source`, `r.flags`, `r.global`, …). -/
def regexGetter? (d : Dispatch) (v : Val) (k : String) : JS (Option Val) := do
  if !["source", "flags", "global", "ignoreCase", "multiline", "dotAll", "unicode", "unicodeSets",
      "sticky", "hasIndices"].contains k then return none
  match v with
  | .ref a =>
    let o ← load a
    if o.kind matches .regex .. then return some (← regexMethod d a o k #[]) else return none
  | _ => return none

def getPropP (d : Dispatch) (v : Val) (k : Key) : JS Val := do
  if let some r ← regexGetter? d v k.toString then return r
  if let some (a, o) ← platformHost? v then
    match Node.platformGet? a o k with
    | some run => return ← run
    | none => unsup s!"property {k.toString} of a platform object"
  resolveExt (← getPropD d v k)

def getVP (d : Dispatch) (v k : Val) : JS Val := do getPropP d v (← toKey k)

/-- `o[k] = x`: an untranslated value the shims or a mock define is written as that object. -/
def putVP (d : Dispatch) (v k x : Val) : JS Unit := do putVD d (← resolveExt v) k x

def builtinGetP (d : Dispatch) (v : Val) (k : String) : JS Val := do
  if let some r ← regexGetter? d v k then return r
  if (← platformHost? v).isSome then return ← getPropP d v (Str.ofString k)
  resolveExt (← builtinGetD d v k)

def callMethodP (d : Dispatch) (recv : Val) (m : String) (args : Array Val) : JS Val := do
  match recv with
  | .ref _ =>
    if let some (a, o) ← platformHost? recv then
      match o.kind with
      | .native "host:Timeout" #[.num f] | .native "host:Immediate" #[.num f] =>
        match timerMethod? a f.toUInt64.toNat m with
        | some run => return ← run
        | none => unsup s!"method {m} of a timer"
      | .native "host:Buffer" #[.str s] =>
        if let some run := bufferExtra? a (Node.bytesOfStr s) m args then return ← run
      | _ => pure ()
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
