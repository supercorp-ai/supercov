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

/-- Node builtins that may be imported without the `node:` prefix. -/
def bareBuiltins : List String :=
  ["path", "path/posix", "os", "url", "util", "fs", "fs/promises", "crypto", "events", "stream",
   "http", "https", "net", "tls", "child_process", "process", "buffer", "string_decoder", "zlib",
   "assert", "querystring", "readline", "timers", "timers/promises", "dns", "worker_threads"]

def platformName (n : String) : JS String := do
  let n ← canonName n
  -- The shims reach the models of a module they replace as `lean:model/<module>`.
  if n.startsWith "lean:model/" then return "node:" ++ (n.drop 11).toString
  -- A builtin imported by its bare name (`from "path"`) is the `node:` module.
  let n := if bareBuiltins.any (fun b => n.startsWith (b ++ "#")) then "node:" ++ n else n
  -- `node:process` is the running program instance's `process` global (a spawned child's own).
  if n.startsWith "node:process#" then
    let rest := (n.drop 13).toString
    let rest := if rest.startsWith "default" then (rest.drop 7).toString
      else if rest.startsWith "*" then (rest.drop 1).toString else "." ++ rest
    return "global:process" ++ rest
  -- `globalThis.x` (and Node's `global.x`) is the global `x`.
  if n.startsWith "global:globalThis." then return "global:" ++ (n.drop 18).toString
  if n.startsWith "global:global." then return "global:" ++ (n.drop 14).toString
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
  let inst := (← get).inst
  -- `globalThis.X` is the global `X`.
  let path := if path.startsWith "globalThis." then (path.drop 11).toString else path
  -- A program instance's own `process` (a spawned child's).
  let path := if inst > 0 && (path == "process" || path.startsWith "process.") then
      if gs.any (·.1 == s!"process@{inst}") then s!"process@{inst}" ++ (path.drop 7).toString else path
    else path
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
    -- `import.meta.filename` and `import.meta.dirname`: the module's file and its directory
    if n.endsWith "#import.meta.filename" || n.endsWith "#import.meta.dirname" then
      let dirOnly := n.endsWith "#import.meta.dirname"
      let suffix := if dirOnly then "#import.meta.dirname" else "#import.meta.filename"
      let path := n.toList.take (n.length - suffix.length)
      let path := if dirOnly then ((path.reverse.dropWhile (· != '/')).drop 1).reverse else path
      match ← callExt "env:project.root" .undef #[] with
      | .str root =>
        let rest := String.ofList path
        return .str (Str.ofString (if rest.isEmpty then root.toString else s!"{root.toString}/{rest}"))
      | _ => unsup "import.meta without a project root"
    let name ← platformName n
    if name.startsWith "global:" then
      if let some (x, _) ← definedGlobal? (name.drop 7).toString then return x
      -- a property of the global object Node does not define (`globalThis.window`): absent
      if n.startsWith "global:globalThis." || n.startsWith "global:global." then
        let first := String.ofList ((name.drop 7).toString.toList.takeWhile (· != '.'))
        unless nodeGlobalNames.contains first || (← get).globals.any (·.1 == first) do
          return .undef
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
  name.startsWith "global:Array.prototype." || name.startsWith "global:Promise.prototype." ||
  name.startsWith "global:Set.prototype." || name.startsWith "global:Map.prototype." ||
  name.startsWith "global:Timeout.prototype." ||
  (name.startsWith "global:" && name.endsWith ".prototype") ||
  (name.startsWith "global:" && globalObjects.contains (name.drop 7).toString) ||
  (Node.platformCall? name .undef #[]).isSome ||
  (Node.platformCall? name .undef #[.str (Str.ofString "")]).isSome

def isPrimitive : Val → Bool
  | .undef | .null | .bool _ | .num _ | .str _ => true
  | _ => false

/-- An operand of `===` / `==` resolved. A built-in `Set.prototype` / `Map.prototype` method
value stays itself: it was read before the program replaced that method (a read after reaches the
replacement), and resolving its name again would give the replacement. -/
def resolveOperand (v : Val) : JS Val := do
  match v with
  | .ext n =>
    if n.startsWith "global:Set.prototype." || n.startsWith "global:Map.prototype." then return v
    resolveExt v
  | _ => return v

/-- `===` that resolves imports the models know and compares an import known not to be a
primitive with a primitive as unequal. Two different untranslated imports, or an import and an
object, stay `unsup` (they may be the same object). -/
def strictEqP (a b : Val) : JS Bool := do
  let a ← resolveOperand a
  let b ← resolveOperand b
  -- A built-in Set/Map method is itself and nothing else (no program value is a built-in).
  let builtinMethod (v : Val) : Option String := match v with
    | .ext n => if n.startsWith "global:Set.prototype." || n.startsWith "global:Map.prototype." then some n else none
    | _ => none
  match builtinMethod a, builtinMethod b with
  | some x, some y => return x == y
  | some _, none | none, some _ => return false
  | none, none => pure ()
  match a, b with
  | .ext n, v | v, .ext n =>
    -- an error's opaque stack (a string): unequal to any value that is not a string
    if n.startsWith opaqueStackPrefix && !(v matches .str _ | .ext _) then return false
    -- a built-in prototype is never a program's object (getPrototypeOf gives it as `.ext`)
    if n.startsWith "global:" && n.endsWith ".prototype" && v matches .ref _ then return false
    if isPrimitive v && (← extNotPrimitive n) then return false
    strictEq a b
  | _, _ => strictEq a b

/-- `==`: `f == null` is `false` for an import known not to be a primitive. -/
def looseEqP (a b : Val) : JS Bool := do
  let a ← resolveOperand a
  let b ← resolveOperand b
  match a, b with
  | .ext n, v | v, .ext n =>
    if (v matches .undef | .null) && (n.startsWith opaqueStackPrefix || (← extNotPrimitive n)) then return false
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
    if n.startsWith opaqueStackPrefix then return .str (Str.ofString "string")
    let name ← platformName n
    let g := if name.startsWith "global:" then some (name.drop 7).toString else none
    -- `Function.prototype` is callable; the other prototype objects are not.
    if name == "global:Function.prototype" then return .str (Str.ofString "function")
    if name.startsWith "global:" && name.endsWith ".prototype" &&
        (splitChar (name.drop 7).toString '.').length == 2 then
      return .str (Str.ofString "object")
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

/-- ToString with the platform's objects: a `Buffer` reads as its UTF-8 text (its `toString()`,
as `ToPrimitive` calls it). Other values are `toStr`'s. -/
def toStrP (v : Val) : JS Str := do
  match v with
  | .ref a =>
    match (← load a).kind with
    | .native "host:Buffer" #[.str s] => return (Node.utf8Decode (Node.bytesOfStr s)).getD #[]
    -- a URL reads as its `href`
    | .native "host:URL" ud => return (Node.urlOfData ud).href
    | _ => toStr v
  | _ => toStr v

def isBuffer : Val → JS Bool
  | .ref r => return ((← load r).kind matches .native "host:Buffer" _)
  | _ => return false

/-- A call of a global the library implements, with the platform's objects: `String(buffer)`
is its text. -/
def globalCallP (d : Dispatch) (name : String) (args : Array Val) : JS Val := do
  if name == "String" && args.size > 0 then return .str (← toStrP args[0]!)
  globalCall d name args

/-- `+` with the platform's objects (`out += chunk` over `Buffer` chunks). -/
def addP (a b : Val) : JS Val := do
  match a, b with
  | .ref _, _ | _, .ref _ =>
    if (← isBuffer a) || (← isBuffer b) then return .str ((← toStrP a) ++ (← toStrP b))
    add a b
  | _, _ => add a b

/-! ## Timers and the virtual clock -/

/-- Node's timer delay: a number from 1 to 2³¹−1 ms, anything else 1. -/
def timerDelay (v : Val) : JS Nat := do
  let f ← match v with
    | .undef => pure 0
    | _ => toNum v
  if f.isNaN || f < 1 || f > 2147483647 then return 1
  return f.floorK.toUInt64.toNat

/-- Queue a macrotask; returns its id. -/
def schedule (fn : Val) (delay : Nat) (args : Array Val) (every : Option Nat := none)
    (resource : String := "") : JS Nat := do
  let h ← get
  let id := h.nextTimer
  -- an instance that exited schedules nothing (its pending deliveries may still call its code)
  if h.inst > 0 && h.ended.contains h.inst then
    set { h with nextTimer := id + 1 }
    return id
  set { h with nextTimer := id + 1,
               timers := h.timers.push { id, due := h.clock + delay, seq := id, fn, args, every, inst := h.inst, resource } }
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
    timerObject "Timeout" (← schedule f (← timerDelay (args[1]?.getD .undef)) (args.extract 2 args.size) (resource := "Timeout"))
  | "global:setInterval" => some do
    let f ← fnArg
    let ms ← timerDelay (args[1]?.getD .undef)
    timerObject "Timeout" (← schedule f ms (args.extract 2 args.size) (some ms) "Timeout")
  | "global:setImmediate" => some do
    let f ← fnArg
    timerObject "Immediate" (← schedule f 0 (args.extract 1 args.size) (resource := "Immediate"))
  | "global:clearTimeout" | "global:clearInterval" | "global:clearImmediate" => some do
    clearTimer a0; return .undef
  | "global:queueMicrotask" => some do
    let task ← alloc { kind := .native "instTask" #[← fnArg, .num (← get).inst.toFloat], props := #[] }
    enqueue (.reaction (.fn (.ref task)) .undef false none)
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
  -- A handle that keeps the running program instance alive (a child's listening server):
  -- `hold()` returns its token, `release(token)` lets it go.
  -- a live handle of the running instance, or of instance `a0`
  | "lean:prim#hold" => some do
    let h ← get
    let i := match a0 with | .num f => f.toUInt64.toNat | _ => h.inst
    set { h with held := h.held.push i }
    return .num i.toFloat
  -- `fn` exits spawned instance `a0` once it is idle (`Loop.idleExits`)
  | "lean:prim#exitWhenIdle" => some do
    let i := (← toNum a0).toUInt64.toNat
    modify fun h => { h with exiters := h.exiters.push (i, arg args 1) }
    return .undef
  -- spawned instance `a0` has exited (a signal, `process.exit`): its timers never fire, its
  -- handles and suspended awaits no longer keep anything running, and its code a later delivery
  -- reaches does not run (`checkHalted`)
  | "lean:prim#endInstance" => some do
    let i := (← toNum a0).toUInt64.toNat
    if i == 0 then unsup "ending the test process"
    modify fun h => { h with
      timers := h.timers.filter (·.inst != i), held := h.held.filter (· != i),
      waiting := h.waiting.filter (· != i), exiters := h.exiters.filter (·.1 != i),
      crashers := h.crashers.filter (·.1 != i), ended := h.ended.push i,
      halted := h.halted.push i }
    return .undef
  -- `fn(error)` ends spawned instance `a0` when a macrotask of it throws (`Loop.runLoop`)
  | "lean:prim#onCrash" => some do
    let i := (← toNum a0).toUInt64.toNat
    modify fun h => { h with crashers := h.crashers.push (i, arg args 1) }
    return .undef
  | "lean:prim#release" => some do
    let i := (← toNum a0).toUInt64.toNat
    modify fun h => { h with held := h.held.erase i }
    return .undef
  | "lean:prim#pendingTimers" => some do
    return .num ((← get).timers.filter (·.refd)).size.toFloat
  -- the running instance's referenced timers and immediates, as `process.getActiveResourcesInfo`
  -- names them, in the order they were scheduled
  | "lean:prim#activeTimers" => some do
    let h ← get
    newArray ((h.timers.filter fun t => t.refd && t.inst == h.inst && t.resource != "").qsort
      (·.seq < ·.seq) |>.map fun t => .str (Str.ofString t.resource))
  -- `Object.defineProperty(o, k, { get, set, enumerable })`: an own accessor.
  | "lean:prim#defineAccessor" => some do
    let o := a0
    let k := args.getD 1 .undef
    let g := args.getD 2 .undef
    let s := args.getD 3 .undef
    let enumerable := truthy (args.getD 4 .undef)
    let .ref _ := o | typeError "Object.defineProperty called on non-object"
    defineLiteralAccessor o k g s enumerable
    return o
  -- A fresh instance of the linked program at a module (a spawned child process runs it):
  -- `spawn(path, process)`, answered by the program's dispatch.
  -- a program that calls `process.exit` while its modules are evaluated stops there: its
  -- instance is still what the spawn returns
  | "lean:prim#spawn" => some do haltable (d spawnFid .undef #[] args) fun i => pure (.num i.toFloat)
  -- `process.exit` of spawned instance `a0` (else the running one; its exit already reported):
  -- it runs nothing more, and if it is the one running it stops here (`haltMark`)
  | "lean:prim#halt" => some do
    let h ← get
    let i := match a0 with | .num f => f.toUInt64.toNat | _ => h.inst
    if i == 0 then unsup "halting the test process"
    set { h with halted := h.halted.push i }
    if h.inst == i then throw (.unsup haltMark)
    return .undef
  -- Whether a function is a class or a built-in constructor (`new`-able, with a prototype) rather
  -- than an arrow or a plain function: `assert.throws` tells an error class from a validator so.
  | "lean:prim#isClass" => some do
    match a0 with
    | .ext n => return .bool ((← platformName n).startsWith "global:")
    | .ref a => return .bool ((← load a).kind matches .classCtor ..)
    | _ => return .bool false
  -- CreateDataProperty: an own enumerable data property, even under a name `o[k] = v` would
  -- not create (`__proto__`).
  | "lean:prim#defineData" => some do
    let .ref a := a0 | typeError "Object.defineProperty called on non-object"
    let k ← toKey (args.getD 1 .undef)
    let x := args.getD 2 .undef
    let o ← load a
    if !(o.kind matches .plain) then unsup "defining a property of a built-in object"
    if o.hidden.any (·.1 == k) then unsup "redefining a non-enumerable property"
    match o.props.findIdx? (·.1 == k) with
    | some i => store a { o with props := o.props.set! i (k, x) }
    | none => store a { o with props := o.props.push (k, x) }
    return a0
  -- `Object.defineProperty(o, k, desc)` with a data descriptor: `(o, k, hasValue, value,
  -- writable, enumerable, configurable)`, an attribute `undefined` when the descriptor leaves it
  -- out (then the property's current one, or `false` for a new property).
  | "lean:prim#defineOwn" => some do
    let .ref a := a0 | typeError "Object.defineProperty called on non-object"
    let k ← toKey (args.getD 1 .undef)
    let o : Obj ← load a
    if o.kind.isHost then unsup "Object.defineProperty on a platform object"
    if o.kind matches .array then unsup "Object.defineProperty on an array"
    if o.fixed.contains k then unsup "redefining a non-configurable property"
    let cur : Option (Val × Bool) := match o.props.find? (·.1 == k) with
      | some (_, x) => some (x, true)
      | none => match o.hidden.find? (·.1 == k) with
        | some (_, .data x) => some (x, false)
        | _ => none
    if (o.hidden.find? (·.1 == k)).any (·.2 matches .accessor ..) then
      unsup "redefining an accessor as a data property"
    let flag (i : Nat) (dflt : Bool) : Bool :=
      match args.getD i .undef with | .undef => dflt | v => truthy v
    let value := if truthy (args.getD 2 .undef) then args.getD 3 .undef else (cur.map (·.1)).getD .undef
    let writable : Bool := flag 4 (cur.isSome && !o.readOnly.contains k)
    let enumerable : Bool := flag 5 ((cur.map (·.2)).getD false)
    let configurable : Bool := flag 6 cur.isSome
    let o' : Obj := match enumerable with
      | true =>
        match o.props.findIdx? (·.1 == k) with
        | some i => { o with props := o.props.set! i (k, value) }
        | none => { o with hidden := o.hidden.filter (·.1 != k), props := o.props.push (k, value) }
      | false =>
        let o : Obj := o.dropProp k
        match o.hidden.findIdx? (·.1 == k) with
        | some i => { o with hidden := o.hidden.set! i (k, .data value) }
        | none => { o with hidden := o.hidden.push (k, .data value) }
    let readOnly := o'.readOnly.filter (· != k)
    store a { o' with readOnly := cond writable readOnly (readOnly.push k),
                      fixed := cond configurable o'.fixed (o'.fixed.push k) }
    return a0
  -- `[[GetOwnProperty]]` present (`Object.hasOwn`): enumerable or not. `undefined` for a value
  -- that is not a heap object (the shim decides those).
  | "lean:prim#hasOwn" => some do
    let k ← toKey (args.getD 1 .undef)
    -- A built-in global (a constructor, `Function.prototype`): none of a program's own names.
    if let .ext n := a0 then
      let name ← platformName n
      if name.startsWith "global:" then
        if ["prototype", "length", "name", "constructor", "captureStackTrace", "stackTraceLimit",
            "call", "apply", "bind", "toString", "valueOf", "hasOwnProperty"].contains k.toString ||
            k.toString.startsWith "@@" || (← definedGlobal? s!"{(name.drop 7).toString}.{k.toString}").isSome then
          unsup s!"own property {k.toString} of a built-in"
        return .bool false
    let .ref a := a0 | return .undef
    let k ← toKey (args.getD 1 .undef)
    let o : Obj ← load a
    if (ownSlot o k).isSome then return .bool true
    match o.kind with
    | .array => return .bool (k == Str.ofString "length")
    | .closure .. | .classCtor .. =>
      if ["length", "name"].contains k.toString then unsup "own property of a function's length or name"
      return .bool false
    | _ => return .bool false
  -- `Object.getOwnPropertyDescriptor` as `[value, writable, enumerable, configurable]` or
  -- `[get, set, enumerable, configurable, "accessor"]`; `undefined` when there is none, `null`
  -- for a value that is not a heap object.
  | "lean:prim#ownDescriptor" => some do
    let .ref a := a0 | return .null
    let k ← toKey (args.getD 1 .undef)
    let o : Obj ← load a
    let configurable := Val.bool !(o.fixed.contains k)
    match o.props.find? (·.1 == k) with
    | some (_, x) => newArray #[x, .bool !(o.readOnly.contains k), .bool true, configurable]
    | none =>
      match o.hidden.find? (·.1 == k) with
      | some (_, .data x) => newArray #[x, .bool !(o.readOnly.contains k), .bool false, configurable]
      | some (_, .accessor g s) =>
        newArray #[g, s, .bool (o.enumAt.any (·.1 == k)), configurable, .str (Str.ofString "accessor")]
      | none =>
        if o.kind matches .array && k == Str.ofString "length" then unsup "descriptor of an array's length"
        return .undef
  -- `Object.getPrototypeOf`.
  | "lean:prim#getPrototypeOf" => some do
    match a0 with
    | .ref a =>
      let o : Obj ← load a
      if let some p := o.proto then return .ref p
      match o.kind with
      | .classCtor _ _ parent _ => return if parent matches .undef then .ext "global:Function.prototype" else parent
      | .closure .. => return .ext "global:Function.prototype"
      | .plain => return .ext "global:Object.prototype"
      | .array => return .ext "global:Array.prototype"
      | .error n => return .ext s!"global:{n.toString}.prototype"
      | _ => unsup "Object.getPrototypeOf of a built-in object"
    | .ext n =>
      let name ← platformName n
      if name == "global:Function.prototype" then return .ext "global:Object.prototype"
      if name == "global:Object.prototype" then return .null
      let g := (name.drop 7).toString
      if name.startsWith "global:" && globalObjects.contains g && !globalNonFunctions.contains g then
        return .ext "global:Function.prototype"
      unsup s!"Object.getPrototypeOf of {name}"
    | .undef | .null => typeError "Cannot convert undefined or null to object"
    | _ => unsup "Object.getPrototypeOf of a primitive"
  -- `Object.create(proto)`.
  | "lean:prim#objectCreate" => some do
    match a0 with
    | .null => newObject #[]
    | .ref p => return .ref (← alloc { kind := .plain, props := #[], proto := some p })
    | .ext n =>
      if (← platformName n) == "global:Object.prototype" then newObject #[]
      else unsup s!"Object.create with the prototype {n}"
    | _ => typeError "Object prototype may only be an Object or null"
  -- OrdinaryHasInstance (`Function.prototype[Symbol.hasInstance]`): `(constructor, value)`.
  | "lean:prim#ordinaryHasInstance" => some do
    instanceOf (args.getD 1 .undef) a0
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
      (if f < 0 then -((-f).floorK.toUInt64.toNat : Int) else (f.floorK.toUInt64.toNat : Int))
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

/-- `util.inspect` with `compact: false` (and `depth` a number or `null`, no colours): every
property and element on its own line, indented two spaces per level, as Node's
`reduceToSingleString` writes it when `compact` is not a number. Plain objects and arrays only. -/
partial def inspectExpanded (v : Val) (depth : Option Nat) (level indent : Nat) (seen : Array Ref) : JS Str := do
  match v with
  | .undef => return Node.S "undefined"
  | .null => return Node.S "null"
  | .bool b => return Node.S (if b then "true" else "false")
  | .num f => return Node.formatNum f
  | .str t => Node.formatPrimStr t indent
  | .ext _ => unsup "inspect of an import"
  | .ref a =>
    if seen.contains a then unsup "inspect of a circular structure"
    let o ← load a
    let sh ← Node.shapeOf o
    let (isArr, n) := match sh with | .arr xs => (true, xs.size) | .obj ps => (false, ps.size)
    if n == 0 then return Node.S (if isArr then "[]" else "{}")
    if let some dmax := depth then
      if level > dmax then return Node.S (if isArr then "[Array]" else "[Object]")
    let seen := seen.push a
    let mut output : Array Str := #[]
    match sh with
    | .arr xs =>
      if xs.size > 100 then unsup "inspect of an array longer than maxArrayLength"
      for x in xs do output := output.push (← inspectExpanded x depth (level + 1) (indent + 2) seen)
    | .obj ps =>
      for (k, x) in ps do
        output := output.push (Node.keyName k ++ Node.S ": " ++ (← inspectExpanded x depth (level + 1) (indent + 2) seen))
    let nl := Node.S "\n" ++ Node.spaces indent
    let sep := Node.S "," ++ nl ++ Node.S "  "
    return Node.S (if isArr then "[" else "{") ++ nl ++ Node.S "  " ++ Node.joinStrs output sep ++ nl ++
      Node.S (if isArr then "]" else "}")

/-- `util.inspect(v, options)` when the options ask for the expanded form (`compact: false`). -/
def inspectOptions? (name : String) (args : Array Val) : JS (Option Val) := do
  let (m, p, isNew) := Node.splitName name
  unless m == "util" && p == "inspect" && !isNew do return none
  let .ref oa := arg args 1 | return none
  let o ← load oa
  unless o.kind matches .plain do return none
  let mut depth : Option Nat := some 2
  let mut expanded := false
  for (k, x) in o.props do
    match k.toString, x with
    | "compact", .bool false => expanded := true
    | "colors", .bool false => pure ()
    | "depth", .null => depth := none
    | "depth", .num f => depth := if f.isInf then none else some f.toUInt64.toNat
    | _, _ => return none
  unless expanded do return none
  return some (.str (← inspectExpanded (arg args 0) depth 0 0 #[]))

def callValP (d : Dispatch) (f this : Val) (args : Array Val) : JS Val := do
  if let .ext name := f then
    if let some (g, recv) ← mockedExt? name then
      return ← callVal d g (if this matches .undef then recv else this) args
    let name ← platformName name
    -- A built-in `Set.prototype` / `Map.prototype` method read as a value (`const add =
    -- Set.prototype.add`, `add.call(s, x)`): the built-in, whatever the program put there since.
    if name.startsWith "global:Set.prototype." || name.startsWith "global:Map.prototype." then
      let rest := (name.drop 21).toString
      let viaCall := rest.endsWith ".call"
      let m := if viaCall then (rest.take (rest.length - 5)).toString else rest
      if setMapMethodNames.contains m then
        let (this, args) := if viaCall then (args.getD 0 .undef, args.extract 1 args.size) else (this, args)
        let wantSet := name.startsWith "global:Set."
        if let .ref a := this then
          match (← load a).kind with
          | .set _ => if wantSet then return ← setMapBuiltin d a m args
          | .map _ => if !wantSet then return ← setMapBuiltin d a m args
          | _ => pure ()
        throwTypeError s!"Method {(name.drop 7).toString.replace ".call" ""} called on incompatible receiver"
    if name.startsWith "global:" then
      if let some (g, recv) ← definedGlobal? (name.drop 7).toString then
        let recv := if this matches .undef then recv else this
        -- An array method of a global's array (`process.argv.slice(2)`)
        if let .ext m := g then
          if m.startsWith "global:Array.prototype." && !((m.drop 23).toString.contains '.') then
            if let .ref a := recv then
              if (← load a).kind matches .array then
                return ← callMethod d recv (m.drop 23).toString args
        return ← callVal d g recv args
    if name == "global:String" && args.size > 0 then return .str (← toStrP args[0]!)
    -- `Array(n)` called is `new Array(n)`.
    if name == "global:Array" then return ← newBuiltin "Array" args
    if isLoopPrim name then
      if let some run := loopPrim? d name args then return ← run
    if name == "global:process.cwd" then return ← callExt "env:process.cwd()" .undef #[]
    -- `path.resolve` of relative paths resolves against the working directory, as Node does.
    if (name == "node:path#resolve" || name.endsWith ".resolve" && name.startsWith "node:path#") &&
        args.all (· matches .str _) &&
        !args.any (fun a => match a with | .str p => p.size > 0 && p[0]! == '/'.toNat.toUInt16 | _ => false) then
      let cwd ← callExt "env:process.cwd()" .undef #[]
      if let some run := Node.platformCall? name this (#[cwd] ++ args) then return ← run
    -- `path.relative` of relative paths: both sides resolved against the working directory first.
    if name == "node:path#relative" && args.size ≥ 2 && args.all (· matches .str _) then
      let cwd ← callExt "env:process.cwd()" .undef #[]
      let mut abs : Array Val := #[]
      for a in args.extract 0 2 do
        match Node.platformCall? "node:path#resolve" .undef #[cwd, a] with
        | some run => abs := abs.push (← run)
        | none => abs := abs.push a
      if let some run := Node.platformCall? name this abs then return ← run
    if name.startsWith "global:Timeout.prototype." then
      let m := (name.drop 25).toString
      if let .ref a := this then
        match (← load a).kind with
        | .native "host:Timeout" #[.num f] | .native "host:Immediate" #[.num f] =>
          if let some run := timerMethod? a f.toUInt64.toNat m then return ← run
        | _ => pure ()
      unsup s!"Timeout.prototype.{m} called on another value"
    -- An `Array.prototype` method called with an explicit `this` (`[].slice.call(xs, 1)`).
    if name.startsWith "global:Promise.prototype." then
      let viaCall := name.endsWith ".call"
      let m := ((name.drop 25).toString.replace ".call" "")
      let (this, args) := if viaCall then (args.getD 0 .undef, args.extract 1 args.size) else (this, args)
      if let .ref a := this then
        if (← load a).kind matches .promise .. then return ← callMethod d this m args
    if name.startsWith "global:Array.prototype." then
      let viaCall := name.endsWith ".call"
      let viaApply := name.endsWith ".apply"
      let m := ((name.drop 23).toString.replace ".call" "").replace ".apply" ""
      let (this, args) ← if viaCall then pure (args.getD 0 .undef, args.extract 1 args.size)
        -- `Array.prototype.push.apply(target, items)`: the items as the arguments
        else if viaApply then do
          let xs ← match args.getD 1 .undef with
            | .undef | .null => pure #[]
            | .ref b => do
              let o ← load b
              if o.kind matches .array && !hasHoles o then pure (arrayElems o)
              else unsup "apply with an array-like"
            | _ => typeError "CreateListFromArrayLike called on non-object"
          pure (args.getD 0 .undef, xs)
        else pure (this, args)
      match this with
      | .ref a =>
        if (← load a).kind matches .array then return ← callMethod d this m args
      | .num _ | .bool _ =>
        -- A primitive `this` is an object with no `length`: a read-only method sees no elements.
        if ["slice", "map", "filter", "join", "indexOf", "includes", "some", "every", "find",
            "findIndex"].contains m then
          return ← callMethod d (← newArray #[]) m args
      | _ => pure ()
    if name == "global:JSON.stringify" then return ← globalCall d "JSON.stringify" args
    -- `Error.captureStackTrace(error)`: sets the error's `stack`, which the model never reads (a
    -- read of an error's `stack` is outside); another object would get a `stack` it would read
    if name == "global:Error.captureStackTrace" then
      if let .ref a := args.getD 0 .undef then
        if (← load a).kind matches .error _ then return .undef
      unsup "Error.captureStackTrace of an object that is not an error"
    -- `delete o[k]`, as a call: `false` for a property that cannot be deleted
    if name == "global:Reflect.deleteProperty" then
      let o := args.getD 0 .undef
      unless o matches .ref _ do throwTypeError "Reflect.deleteProperty called on non-object"
      return ← tryCatch (deleteProp o (args.getD 1 .undef)) fun e => match e with
        | .throw _ => pure (.bool false)
        | e => throw e
    -- `Error(msg, { cause })` called without `new` makes an error all the same.
    if ["global:Error", "global:TypeError", "global:RangeError", "global:SyntaxError",
        "global:ReferenceError"].contains name then
      return ← construct d (.ext name) args
    -- Randomness the shims make deterministic (`crypto.randomUUID`, a counter).
    if name == "node:crypto#randomUUID" || name == "crypto#randomUUID" then
      if let some (g, _) ← definedGlobal? "crypto.randomUUID" then return ← callVal d g .undef args
    if name == "node:crypto#randomInt" || name == "crypto#randomInt" || name == "node:crypto#*.randomInt" then
      if let some (g, _) ← definedGlobal? "crypto.randomInt" then return ← callVal d g .undef args
    -- `BigInt(x)`: an integral number, a decimal integer string, or a bigint.
    if name == "global:BigInt" then
      match args.getD 0 .undef with
      | .num f =>
        if f.isNaN || f.isInf || f.floorK != f then
          return ← throwVal (← newError "RangeError" (.str (Str.ofString
            s!"The number {(numToStrS f).toString} cannot be converted to a BigInt because it is not an integer")))
        if f.abs ≥ maxSafe then unsup "BigInt of a number beyond 2^53"
        let n : Int := if f < 0 then -((-f).toUInt64.toNat : Int) else (f.toUInt64.toNat : Int)
        return ← newBig n
      | .str t =>
        match t.toString.trimAscii.toString.toInt? with
        | some n => return ← newBig n
        | none => unsup "BigInt of a string that is not a decimal integer"
      | v =>
        if (← bigOf? v).isSome then return v
        unsup "BigInt of this value"
    if name == "global:Buffer.allocUnsafe" || name == "global:Buffer.allocUnsafeSlow" then
      if let some run := Node.platformCall? "global:Buffer.alloc" this #[args.getD 0 .undef] then return ← run
    if let some r ← inspectOptions? name args then return r
    if let some run := Node.platformCall? name this args then return ← run
    -- `format.apply(util, args)`, `format.call(util, x)` on a function a model implements: the
    -- function with that `this` and those arguments.
    let viaApply := name.endsWith ".apply"
    if name.startsWith "node:" && (viaApply || name.endsWith ".call") then
      let base := (name.take (name.length - (if viaApply then 6 else 5))).toString
      let (this', args') ← if !viaApply then pure (args.getD 0 .undef, args.extract 1 args.size)
        else do
          let xs ← match args.getD 1 .undef with
            | .undef | .null => pure #[]
            | .ref b => do
              let o ← load b
              if o.kind matches .array && !hasHoles o then pure (arrayElems o)
              else unsup "apply with an array-like"
            | _ => typeError "CreateListFromArrayLike called on non-object"
          pure (args.getD 0 .undef, xs)
      if let some run := Node.platformCall? base this' args' then return ← run
  callVal d f this args

def constructP (d : Dispatch) (c : Val) (args : Array Val) : JS Val := do
  if let .ext name := c then
    if let some (g, _) ← mockedExt? name then return ← construct d g args
    -- `new Set(xs)` / `new Map(xs)` while the program has replaced `Set.prototype.add` /
    -- `Map.prototype.set`: the constructor calls it once per element, as the spec's does.
    if (name == "global:Set" || name == "global:Map") && !(arg args 0 matches .undef | .null) then
      let m := if name == "global:Set" then "Set.prototype.add" else "Map.prototype.set"
      if let some (_, f) := (← get).globals.find? (·.1 == m) then
        let coll ← construct d c #[]
        for x in ← iterate (arg args 0) do
          if name == "global:Set" then discard (callVal d f coll #[x])
          else discard (callVal d f coll #[← getV x (.num 0), ← getV x (.num 1)])
        return coll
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
    -- `new Array(...)`: elements as given; one number makes that many holes, which the model
    -- holds only until `.fill(v)` makes them elements (`new Array(n).fill(0)`).
    if name == "global:Array" then
      match args with
      | #[.num n] =>
        if n < 0 || n.floorK != n || n > 4294967295.0 then throw (.throw (← newError "RangeError" (.str (Str.ofString "Invalid array length"))))
        if n == 0 then return ← newArray #[]
        return .ref (← alloc { kind := .native "arrayHoles" #[.num n], props := #[] })
      | _ => return ← newArray args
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
    | none =>
      -- A timer's method read before it is called (`timer.unref?.()`).
      if (o.kind matches .native "host:Timeout" _ | .native "host:Immediate" _) &&
          ["ref", "unref", "hasRef", "refresh", "close"].contains k.toString then
        return .ext ("global:Timeout.prototype." ++ k.toString)
      unsup s!"property {k.toString} of a platform object"
  resolveExt (← getPropD d v k)

/-- `x instanceof c`: a `Symbol.hasInstance` method on `c` (own or inherited, as a class's
`static [Symbol.hasInstance]`) decides, else OrdinaryHasInstance. -/
def instanceOfP (d : Dispatch) (x c : Val) : JS Val := do
  if let .ref a := c then
    let key := Str.ofString "@@Symbol.hasInstance"
    if (← lookupSlot a key).isSome then
      let h ← getPropP d c key
      if !(h matches .undef | .null) then return .bool (truthy (← callValP d h c #[x]))
  instanceOf x c

/-- `{ ...v }` into `o` (an accessor's getter is called). -/
def spreadIntoP (d : Dispatch) (o v : Val) : JS Unit := spreadInto (getPropP d) o v

/-- `{ a, ...rest } = v` (an accessor's getter is called). -/
def objectRestP (d : Dispatch) (v : Val) (excluded : Array Key) : JS Val := objectRest (getPropP d) v excluded

def getVP (d : Dispatch) (v k : Val) : JS Val := do getPropP d v (← toKey k)

/-- The URL setters for `search`, `username` and `password` (WHATWG URL); `false`: not one of them. -/
def urlSet (a : Ref) (k : String) (x : Val) : JS Bool := do
  let o ← load a
  let some ("URL", ud) := Node.isHost o | return false
  unless ["search", "username", "password"].contains k do return false
  let input ← toStr x
  let cps := (Node.codePoints input).map fun c => if Node.isSurrogate c then 0xFFFD else c
  let u := Node.urlOfData ud
  let params := ud[10]!
  match k with
  | "search" =>
    let q : Option Str :=
      if input.isEmpty then none
      else
        let cps := if cps[0]? == some 63 then cps.extract 1 cps.size else cps
        some (Node.pctEncodeAll cps (if Node.isSpecial u.scheme then Node.inSpecialQuerySet else Node.inQuerySet))
    let u := { u with query := q }
    Node.hostSet a (Node.urlData u params)
    if let .ref pa := params then
      Node.hostSet pa (Node.paramsData (.ref a) (Node.formParse (q.getD #[])))
  | _ =>
    -- A URL with no host (or an empty one) or a file: URL has no credentials to set.
    if u.host.isNone || u.host == some #[] || u.scheme == Str.ofString "file" then return true
    let enc := Node.pctEncodeAll cps Node.inUserinfoSet
    let u := if k == "username" then { u with username := enc } else { u with password := enc }
    Node.hostSet a (Node.urlData u params)
  return true

/-- `o[k] = x`: an untranslated value the shims or a mock define is written as that object; a
URL's `search`, `username` and `password` go through their setters. -/
def putVP (d : Dispatch) (v k x : Val) : JS Unit := do
  let v ← resolveExt v
  if let .ref a := v then
    if let .str ks := k then
      if ← urlSet a ks.toString x then return
  putVD d v k x

def builtinGetP (d : Dispatch) (v : Val) (k : String) : JS Val := do
  if let some r ← regexGetter? d v k then return r
  if (← platformHost? v).isSome then return ← getPropP d v (Str.ofString k)
  resolveExt (← builtinGetD d v k)

/-- Methods on a translated object the platform answers first: an array's in-place `push`,
`new Array(n).fill(v)`, and a plain object's property that holds an import (`shim.path.relative`).
`none`: the ordinary method call. -/
def objectMethod? (d : Dispatch) (a : Ref) (m : String) (args : Array Val) : JS (Option Val) := do
  if m == "push" then
    if let some r ← arrayPush? a args then return some r
  let o ← load a
  match o.kind with
  | .native k data =>
    if k == "arrayHoles" then
      let n := match data[0]? with | some (Val.num n) => n.toUInt64.toNat | _ => 0
      if m == "fill" && args.size ≤ 1 then
        store a { o with kind := .array, props := (Array.replicate n (arg args 0)).mapIdx fun i v => (keyOfNat i, v) }
        return some (.ref a)
      unsup s!"method {m} of an array with holes"
    return none
  | .plain =>
    -- an accessor (a bundler's re-export getter) is read by the ordinary method call
    if let some (.accessor ..) ← lookupSlot a (Str.ofString m) then return none
    if let .ext n ← getPropD noGetters (.ref a) (Str.ofString m) then
      return some (← callValP d (.ext n) (.ref a) args)
    return none
  | _ => return none

/-- `n` in radix `r` (2 to 36), with JavaScript's lowercase digits. -/
def radixDigits (r n : Nat) : String := Id.run do
  if n == 0 then return "0"
  let mut n := n
  let mut acc : List Char := []
  for _ in [0:n.log2 + 1] do
    if n == 0 then break
    let d := n % r
    acc := (if d < 10 then Char.ofNat (48 + d) else Char.ofNat (87 + d)) :: acc
    n := n / r
  return String.ofList acc

/-- A bigint's own methods: `toString(radix?)` and `valueOf()`. -/
def bigintMethod? (recv : Val) (digits : Str) (m : String) (args : Array Val) : Option (JS Val) :=
  match m with
  | "valueOf" => some (pure recv)
  | "toString" => some do
    match (args[0]? : Option Val) with
    | none | some Val.undef => return .str digits
    | some (Val.num r) =>
      if r.floorK != r || r < 2 || r > 36 then
        throwVal (← newError "RangeError" (.str (Str.ofString "toString() radix argument must be between 2 and 36")))
      let some i := digits.toString.toInt? | unsup "a bigint's digits"
      let sign := if i < 0 then "-" else ""
      return .str (Str.ofString (sign ++ radixDigits r.toUInt64.toNat i.natAbs))
    | some _ => unsup "BigInt.prototype.toString with a radix that is not a number"
  | _ => none

def callMethodP (d : Dispatch) (recv : Val) (m : String) (args : Array Val) : JS Val := do
  match recv with
  | .ref a =>
    if let some r ← objectMethod? d a m args then return r
    if let some (a, o) ← platformHost? recv then
      match o.kind with
      | .native "host:Timeout" #[.num f] | .native "host:Immediate" #[.num f] =>
        match timerMethod? a f.toUInt64.toNat m with
        | some run => return ← run
        | none => unsup s!"method {m} of a timer"
      | .native "host:Buffer" #[.str s] =>
        if let some run := bufferExtra? a (Node.bytesOfStr s) m args then return ← run
      | .native "host:BigInt" #[.str s] =>
        if let some run := bigintMethod? recv s m args then return ← run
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
