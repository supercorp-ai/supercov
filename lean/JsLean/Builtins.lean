import Std.Data.HashSet
import JsLean.AsyncGen
/-!
# Built-in methods and calls

`Dispatch` is the module's function table, supplied by translated code: function id, `this`,
captured cells, arguments. Built-ins that take callbacks (`map`, `filter`, …) call back through it.
-/
namespace JsLean

abbrev Dispatch := Nat → Val → Array Val → Array Val → JS Val

/-- What a translated function runs against: the dispatch for the functions it calls (with the
remaining fuel), its module's cells (own variables, then imports), and the module's first
function id in the program (closures hold program-wide ids). -/
structure Link where
  d : Dispatch
  mod : Array Val
  base : Nat

def arg (args : Array Val) (i : Nat) : Val := args[i]?.getD .undef

def typeError {α} (what : String) : JS α := do
  throwVal (← newError "TypeError" (.str (Str.ofString what)))

def sameValueZero (a b : Val) : JS Bool := do
  match a, b with
  | .num x, .num y => return (x == y) || (x.isNaN && y.isNaN)
  | _, _ => strictEq a b

def containsVal (xs : Array Val) (v : Val) : JS Bool := do
  for x in xs do
    if ← sameValueZero x v then return true
  return false

def findIdxVal (xs : Array Val) (v : Val) : JS (Option Nat) := do
  for h : i in [0:xs.size] do
    if ← strictEq xs[i] v then return some i
  return none

/-! ## JSON.stringify (no replacer, no indentation) -/

def hexDigit (n : Nat) : UInt16 := (if n < 10 then 48 + n else 87 + n).toUInt16

def jsonQuote (s : Str) : Str := Id.run do
  let mut out : Str := #[34]
  for h : i in [0:s.size] do
    let u := s[i]
    let n := u.toNat
    let prevHigh := i > 0 && 0xD800 ≤ s[i-1]!.toNat && s[i-1]!.toNat < 0xDC00
    let nextLow := i + 1 < s.size && 0xDC00 ≤ s[i+1]!.toNat && s[i+1]!.toNat < 0xE000
    let lone := (0xD800 ≤ n && n < 0xDC00 && !nextLow) || (0xDC00 ≤ n && n < 0xE000 && !prevHigh)
    if n == 34 then out := out ++ #[92, 34]
    else if n == 92 then out := out ++ #[92, 92]
    else if n == 8 then out := out ++ #[92, 98]
    else if n == 12 then out := out ++ #[92, 102]
    else if n == 10 then out := out ++ #[92, 110]
    else if n == 13 then out := out ++ #[92, 114]
    else if n == 9 then out := out ++ #[92, 116]
    else if n < 0x20 || lone then
      out := out ++ #[92, 117, hexDigit (n / 4096 % 16), hexDigit (n / 256 % 16), hexDigit (n / 16 % 16), hexDigit (n % 16)]
    else out := out.push u
  return out.push 34

/-- `JSON.stringify(v)`; `none` is `undefined` (functions, undefined). -/
def jsonStringify : Nat → Val → JS (Option Str)
  | 0, _ => unsup "JSON.stringify nesting"
  | _, .undef => return none
  | _, .null => return some (Str.ofString "null")
  | _, .bool b => return some (Str.ofString (if b then "true" else "false"))
  | _, .num f => if f.isNaN || f.isInf then return some (Str.ofString "null") else some <$> toStr (.num f)
  | _, .str s => return some (jsonQuote s)
  | _, .ext _ => unsup "JSON.stringify of an import"
  | n + 1, .ref a => do
    let o ← load a
    match o.kind with
    | .native n _ => if n.startsWith "host:" then unsup "JSON.stringify of a platform object" else return none
    | .closure .. => return none
    | .array => do
      if hasHoles o then unsup "JSON.stringify of an array with holes"
      let mut out : Str := #[91]
      let xs := arrayElems o
      for h : i in [0:xs.size] do
        if i > 0 then out := out.push 44
        out := out ++ ((← jsonStringify n xs[i]).getD (Str.ofString "null"))
      return some (out.push 93)
    | .plain => do
      if o.enumAccessors then unsup "JSON.stringify of an object with an accessor"
      if (← lookupSlot a (Str.ofString "toJSON")).isSome then unsup "JSON.stringify calling toJSON"
      let mut out : Str := #[123]
      let mut first := true
      for (k, v) in o.props do
        if let some sv := ← jsonStringify n v then
          if !first then out := out.push 44
          first := false
          out := out ++ jsonQuote k ++ #[58] ++ sv
      return some (out.push 125)
    | .error _ => return some (Str.ofString "{}")
    | _ => unsup "JSON.stringify of a built-in object"

/-! ## Globals the library implements (no callbacks needed) -/

def pureGlobal? (name : String) (args : Array Val) : Option (JS Val) :=
  let a0 := arg args 0
  match name with
  | "Object.keys" | "Object.values" | "Object.entries" => some do
    match a0 with
    | .ref a => do
      let o ← load a
      if o.enumAccessors then
        if name != "Object.keys" then unsup s!"{name} of an object with an accessor"
        if o.props.any (isIndexKey ·.1) || o.enumAt.any (isIndexKey ·.1) then
          unsup "Object.keys of an object with an accessor and index keys"
        return ← newArray (o.enumKeys.map (.str ·.1))
      match name with
      | "Object.keys" => newArray (o.props.map (.str ·.1))
      | "Object.values" => newArray (o.props.map (·.2))
      | _ => do newArray (← o.props.mapM fun (k, v) => newArray #[.str k, v])
    | .undef | .null => typeError "Cannot convert undefined or null to object"
    -- A string's own enumerable keys are its indices; a number's or boolean's are none.
    | .str s =>
      let ks := (List.range s.size).toArray.map fun i => Str.ofString (toString i)
      match name with
      | "Object.keys" => newArray (ks.map .str)
      | "Object.values" => newArray (s.map fun u => .str #[u])
      | _ => do newArray (← (ks.zip s).mapM fun (k, u) => newArray #[.str k, .str #[u]])
    | .num _ | .bool _ => newArray #[]
    | _ => unsup s!"{name} of a primitive"
  -- Own string keys, enumerable or not. Exact where their one order is known: only enumerable
  -- ones (accessors in their places), only non-enumerable ones, or an array's indices.
  | "Object.getOwnPropertyNames" => some do
    match a0 with
    | .ref a => do
      let o ← load a
      let names (ks : Array Key) : JS Val := newArray ((ks.filter (!·.toString.startsWith "@@")).map .str)
      match o.kind with
      | .plain =>
        let nonEnum := o.hidden.filter fun (k, _) => !o.enumAt.any (·.1 == k)
        if o.props.any (isIndexKey ·.1) || o.enumAt.any (isIndexKey ·.1) then
          unsup "Object.getOwnPropertyNames of an object with index keys"
        if nonEnum.isEmpty then names (o.enumKeys.map (·.1))
        else if o.props.isEmpty && o.enumAt.isEmpty then names (o.hidden.map (·.1))
        else unsup "Object.getOwnPropertyNames of an object with enumerable and non-enumerable properties"
      | .array =>
        if hasHoles o || !o.hidden.isEmpty || o.props.any (!isIndexKey ·.1) then unsup "Object.getOwnPropertyNames of an array with holes or extra properties"
        names (o.props.map (·.1) |>.push (Str.ofString "length"))
      | _ => unsup "Object.getOwnPropertyNames of a built-in object"
    | .undef | .null => typeError "Cannot convert undefined or null to object"
    | _ => unsup "Object.getOwnPropertyNames of a primitive"
  | "Array.isArray" => some do
    match a0 with
    | .ref a => return .bool ((← load a).kind matches .array)
    | _ => return .bool false
  | "Math.max" | "Math.min" => some do
    let mut acc : Float := if name == "Math.max" then -1.0/0.0 else 1.0/0.0
    for v in args do
      let x ← toNum v
      if x.isNaN then return .num x
      acc := if name == "Math.max" then max acc x else min acc x
    return .num acc
  | "Math.floor" => some do return .num (← toNum a0).floorK
  | "Math.ceil" => some do return .num (← toNum a0).ceilK
  | "Math.abs" => some do return .num (← toNum a0).abs
  -- Halves round up (towards +∞), as JS does: floor(x + 0.5), keeping NaN and infinities.
  | "Math.round" => some do
    let x ← toNum a0
    return .num (if x.isNaN || x.isInf then x else (x + 0.5).floor)
  | "Math.trunc" => some do
    let x ← toNum a0
    return .num (if x < 0 then x.ceil else x.floor)
  | "Math.sign" => some do
    let x ← toNum a0
    return .num (if x.isNaN then x else if x > 0 then 1 else if x < 0 then -1 else x)
  | "Math.sqrt" => some do return .num (← toNum a0).sqrt
  | "Math.pow" => some do return .num (Float.pow (← toNum a0) (← toNum (arg args 1)))
  | "Number" => some do return .num (← if args.isEmpty then pure 0 else toNum a0)
  | "String" => some do return .str (← if args.isEmpty then pure #[] else toStr a0)
  | "Boolean" => some do return .bool (truthy a0)
  | "JSON.stringify" => some do
    if args.size > 1 && !(arg args 1 matches .undef) then unsup "JSON.stringify with a replacer or indentation" else
    match ← jsonStringify 64 a0 with
    | some s => return .str s
    | none => return .undef
  | "Number.isInteger" => some do match a0 with | .num f => return .bool (!f.isInf && !f.isNaN && f.floorK == f) | _ => return .bool false
  | "Number.isFinite" => some do match a0 with | .num f => return .bool (!f.isInf && !f.isNaN) | _ => return .bool false
  | "Number.isNaN" => some do match a0 with | .num f => return .bool f.isNaN | _ => return .bool false
  | "isNaN" => some do return .bool (← toNum a0).isNaN
  | "isFinite" => some do let f ← toNum a0; return .bool (!f.isNaN && !f.isInf)
  | "Number.isSafeInteger" => some do
    match a0 with
    | .num f => return .bool (!f.isInf && !f.isNaN && f.floor == f && f.abs ≤ 9007199254740991.0)
    | _ => return .bool false
  | _ => none

/-! ## Calling -/

/-- A `WeakMap` or `WeakSet` is a Map or Set object with this hidden marker: only `get`, `set`,
`has`, `delete` (`add`, `has`, `delete`) apply, keys are objects, and it has no size and no
iteration. -/
def weakKey : Key := Str.ofString "[[weak]]"

def isWeak (o : Obj) : Bool := o.hidden.any (·.1 == weakKey)

/-- Values iterated by `for … of` and spread: arrays, strings, Map and Set. -/
def iterate (v : Val) : JS (Array Val) := do
  match v with
  | .ref a =>
    let o ← load a
    match o.kind with
    -- an iterator from keys/values/entries: what it has not yielded yet
    | .native "iter" #[.ref arr, .num i] =>
      let xs := arrayElems (← load arr)
      store a { o with kind := .native "iter" #[.ref arr, .num xs.size.toFloat] }
      return xs.extract i.toUInt64.toNat xs.size
    | _ => iterateBase v
  | _ => iterateBase v
where iterateBase (v : Val) : JS (Array Val) := do
  match v with
  | .str s => return s.map (fun u => .str #[u])  -- code units; surrogate pairs not joined
  | .ref a =>
    let o ← load a
    if isWeak o then typeError "not iterable" else
    if hasHoles o then unsup "iterating an array with holes" else
    match o.kind with
    | .array => return arrayElems o
    | .set es => return es
    | .map es => es.mapM fun (k, x) => newArray #[k, x]
    -- a platform Buffer or Uint8Array: its bytes, as numbers
    | .native "host:Buffer" #[.str s] | .native "host:Uint8Array" #[.str s] =>
      return s.map (fun u => .num u.toNat.toFloat)
    | _ => typeError "not iterable"
  | _ => typeError "not iterable"

/-- An iterator over a snapshot of values (Array, Map and Set `keys`/`values`/`entries`):
`next()` yields them in order; `for … of` and spread read the rest. -/
def newIter (xs : Array Val) : JS Val := do
  let arr ← newArray xs
  return .ref (← alloc { kind := .native "iter" #[arr, .num 0], props := #[] })

/-- `it.next()` of an iterator from `newIter`. -/
def iterNext (a : Ref) (o : Obj) : JS (Option Val) := do
  match o.kind with
  | .native "iter" #[.ref arr, .num i] =>
    let xs := arrayElems (← load arr)
    let n := i.toUInt64.toNat
    let r ← alloc { kind := .plain, props := #[] }
    if h : n < xs.size then
      store a { o with kind := .native "iter" #[.ref arr, .num (i + 1)] }
      putProp (.ref r) (Str.ofString "value") xs[n]
      putProp (.ref r) (Str.ofString "done") (.bool false)
    else
      putProp (.ref r) (Str.ofString "value") .undef
      putProp (.ref r) (Str.ofString "done") (.bool true)
    return some (.ref r)
  | _ => return none

/-- Set a cell holding a flag; `true` when it was already set. -/
def testAndSet (flag : Val) : JS Bool := do
  if truthy (← cellGet flag) then return true
  cellSet flag (.bool true)
  return false

/-- One element of `Promise.all` / `allSettled` settled: store it, and resolve the result when it
was the last. `data`: values array, index, remaining-count cell, result promise, its flag, this
element's already-called flag. -/
def allElement (data : Array Val) (x : Val) : JS Val := do
  match data with
  | #[vals, .num i, remaining, .ref p, pflag, called] =>
    if ← testAndSet called then return .undef
    putProp vals (keyOfNat i.toUInt64.toNat) x
    let n ← toNum (← cellGet remaining)
    cellSet remaining (.num (n - 1))
    if n - 1 == 0 then
      if !(← testAndSet pflag) then resolvePromise p vals
    return .undef
  | _ => unsup "Promise.all element"

/-- Built-in functions that call no user code. -/
def callNative (name : String) (data args : Array Val) : JS Val := do
  let x := arg args 0
  match name, data with
  | "resolve", #[.ref p, flag] => if !(← testAndSet flag) then resolvePromise p x
                                   return .undef
  | "reject", #[.ref p, flag] => if !(← testAndSet flag) then rejectPromise p x
                                  return .undef
  | "allResolve", _ => allElement data x
  | "allSettledResolve", _ => allElement data (← newObject #[(Str.ofString "status", .str (Str.ofString "fulfilled")), (Str.ofString "value", x)])
  | "allSettledReject", _ => allElement data (← newObject #[(Str.ofString "status", .str (Str.ofString "rejected")), (Str.ofString "reason", x)])
  | "nsGet", #[cell] => cellGet cell
  | "valueThunk", #[v] => return v
  | "iterResult", _ => newObject #[(Str.ofString "value", x), (Str.ofString "done", .bool false)]
  | "iterDone", _ => newObject #[(Str.ofString "value", .undef), (Str.ofString "done", .bool true)]
  | "thrower", #[v] => throwVal v
  | "agenNext", #[s] => agenRequest s 0 x
  | "agenThrow", #[s] => agenRequest s 1 x
  | "agenReturn", #[s] => agenRequest s 2 x
  | "agenReturned", #[s] => do agenComplete s (.ok x); return .undef
  | "agenReturnRejected", #[s] => do agenComplete s (.error x); return .undef
  | _, _ => unsup s!"built-in function {name}"

/-- `Object.fromEntries(iterable)`: each entry's `[0]` (as a key) and `[1]`, in order; a repeated
key keeps its first position and takes the last value. -/
def objectFromEntries (v : Val) : JS Val := do
  if v matches .undef | .null then typeError "undefined is not iterable"
  let o ← newObject #[]
  for e in ← iterate v do
    if !(e matches .ref _) then typeError "Iterator value is not an entry object"
    putV o (← getV e (.num 0)) (← getV e (.num 1))
  return o

/-- Real elapsed milliseconds, for timing a run (`__wallMs()`, which only the test shim calls): not
part of any run's meaning, which sees 0. `seed` keeps the call from being hoisted as a constant. -/
@[noinline] unsafe def wallMsImpl (seed : Nat) : Nat :=
  unsafeBaseIO (do let t ← IO.monoMsNow; return if seed == 0x1000000000000000000 then t + 1 else t)

@[implemented_by wallMsImpl]
def wallMs (_seed : Nat) : Nat := 0

/-! ### Backtest instrumentation (`JSLEAN_REACH`, `TEST_NAMES_FILE`)

What each top-level test reaches — the translated functions called (instance-0 ids) and the
modules whose top-level code ran — so a backtest can select the tests a change can affect; and
the tests a run is limited to. Neither is part of any run's meaning: to it each hook is a no-op. -/

initialize reachOn : Bool ← return (← IO.getEnv "JSLEAN_REACH").isSome
initialize reachFns : IO.Ref (Std.HashSet Nat) ← IO.mkRef {}
initialize reachInits : IO.Ref (Std.HashSet String) ← IO.mkRef {}
/-- What the file reached before its first test (its modules' top-level code, `before` hooks):
part of every test's reach. -/
initialize reachBase : IO.Ref (Option (Std.HashSet Nat × Std.HashSet String)) ← IO.mkRef none

@[noinline] unsafe def reachFnImpl (g : Nat) : JS Unit := do
  let n := unsafeBaseIO do
    let s ← reachFns.swap {}
    reachFns.set (s.insert g)
    return if g == 0x1000000000000000000 then 1 else 0
  if n == 1 then throw .fuel

@[noinline] unsafe def reachInitImpl (path : String) : JS Unit := do
  let n := unsafeBaseIO do
    let s ← reachInits.swap {}
    reachInits.set (s.insert path)
    return if path.length == 0x1000000000000000000 then 1 else 0
  if n == 1 then throw .fuel

@[implemented_by reachFnImpl] def reachFn (_g : Nat) : JS Unit := pure ()
@[implemented_by reachInitImpl] def reachInit (_path : String) : JS Unit := pure ()

/-- A top-level test starts: the first time, what was reached so far becomes the file's part. -/
@[noinline] unsafe def reachStartImpl (seed : Nat) : Nat := unsafeBaseIO do
  if reachOn && (← reachBase.get).isNone then
    reachBase.set (some (← reachFns.swap {}, ← reachInits.swap {}))
  return if seed == 0x1000000000000000000 then 1 else 0

/-- A top-level test ended: its reach (the file's part with its own) is appended to the file
`JSLEAN_REACH` names, as one JSON line. -/
@[noinline] unsafe def reachEndImpl (name : String) (seed : Nat) : Nat := unsafeBaseIO do
  let some path ← IO.getEnv "JSLEAN_REACH" | return 0
  let (bf, bi) := (← reachBase.get).getD ({}, {})
  let fns := (← reachFns.swap {}).fold (fun a g => a.insert g) bf
  let inits := (← reachInits.swap {}).fold (fun a p => a.insert p) bi
  let q (t : String) : String := "\"" ++ (t.foldl (fun a c =>
    if c == '"' then a ++ "\\\"" else if c == '\\' then a ++ "\\\\"
    else if c.toNat < 32 then a ++ "\\u00" ++ (if c.toNat < 16 then "0" else "") ++ (Nat.toDigits 16 c.toNat).asString
    else a.push c) "") ++ "\""
  let nums := ",".intercalate ((fns.toArray.qsort (· < ·)).toList.map toString)
  let strs := ",".intercalate ((inits.toArray.qsort (· < ·)).toList.map q)
  let line := s!"\{\"test\":{q name},\"fns\":[{nums}],\"inits\":[{strs}]}"
  let _ ← (do
    let h ← IO.FS.Handle.mk path .append
    h.putStrLn line : IO Unit).toBaseIO
  return if seed == 0x1000000000000000000 then 1 else 0

/-- The tests a run is limited to: the file `TEST_NAMES_FILE` names (one name per line). -/
@[noinline] unsafe def testNamesImpl (seed : Nat) : Option String := unsafeBaseIO do
  let some path ← IO.getEnv "TEST_NAMES_FILE" | return none
  match ← (IO.FS.readFile path).toBaseIO with
  | .ok t => return some (if seed == 0x1000000000000000000 then "" else t)
  | .error _ => return none

@[implemented_by reachStartImpl] def reachStart (_seed : Nat) : Nat := 0
@[implemented_by reachEndImpl] def reachEnd (_name : String) (_seed : Nat) : Nat := 0
@[implemented_by testNamesImpl] def testNames (_seed : Nat) : Option String := none

/-- Call a closure, an import, or a built-in that calls no user code. -/
def callVal0 (d : Dispatch) (f this : Val) (args : Array Val) : JS Val := do
  match f with
  | .ref a =>
    match (← load a).kind with
    | .closure fid cap => d fid this cap args
    | .native name data =>
      if name.startsWith "host:" then typeError "not a function" else callNative name data args
    | .classCtor .. => typeError "Class constructor cannot be invoked without 'new'"
    | _ => typeError "not a function"
  | .ext name =>
    if name.startsWith "global:" then
      if let some run := pureGlobal? (name.drop 7).toString args then return ← run
      if name == "global:Object.fromEntries" then return ← objectFromEntries (arg args 0)
      if name == "global:isNaN" then return .bool (← toNum (arg args 0)).isNaN
      if name == "global:isFinite" then do let f ← toNum (arg args 0); return .bool (!f.isNaN && !f.isInf)
      if name == "global:String.fromCharCode" then
        let mut out : Str := #[]
        for x in args do
          let f ← toNum x
          if f.isNaN || f.isInf then out := out.push 0
          else
            if f.abs ≥ 9007199254740992 then unsup "String.fromCharCode past 2^53"
            let t := if f < 0 then -((-f).floorK) else f.floorK
            let i : Int := if t < 0 then -((-t).toUInt64.toNat : Int) else (t.toUInt64.toNat : Int)
            out := out.push (i % 65536).toNat.toUInt16
        return .str out
      -- code points to UTF-16: one unit below 0x10000, else a surrogate pair; anything but an
      -- integer in [0, 0x10FFFF] is a RangeError naming it (as a number)
      if name == "global:__wallMs" then return .num (Float.ofNat (wallMs (← get).steps))
      if name == "global:__reachStart" then return .num (Float.ofNat (reachStart (← get).steps))
      if name == "global:__reachEnd" then
        return .num (Float.ofNat (reachEnd (← toStr (arg args 0)).toString (← get).steps))
      if name == "global:__testNames" then
        return match testNames (← get).steps with
          | some t => .str (Str.ofString t)
          | none => .undef
      if name == "global:String.fromCodePoint" then
        let mut out : Str := #[]
        for x in args do
          let f ← toNum x
          if f.isNaN || f.isInf || f < 0 || f > 1114111 || f.floorK != f then
            throwVal (← newError "RangeError" (.str (Str.ofString "Invalid code point " ++ numToStrS f)))
          let c := f.toUInt64.toNat
          if c < 65536 then out := out.push c.toUInt16
          else
            let v := c - 65536
            out := (out.push (55296 + v / 1024).toUInt16).push (56320 + v % 1024).toUInt16
        return .str out
      if name == "global:Object.create" then
        unless args.size ≤ 1 || (arg args 1 matches .undef) do unsup "Object.create with properties"
        match arg args 0 with
        | .null => return .ref (← alloc { kind := .plain, props := #[] })
        | .ref p => return .ref (← alloc { kind := .plain, props := #[], proto := some p })
        | _ => typeError "Object prototype may only be an Object or null"
    let ext ← read
    let h ← get
    let (r, h') := ext name this args h
    set h'
    match r with
    | .ok v => return v
    | .error e => throw e
  | _ => typeError "not a function"

def newPromiseVal : JS Val := do return .ref (← newPromise)

/-- `promise.then(onF, onR)` on a promise of this library. -/
def promiseThen (p : Ref) (onF onR : Val) : JS Val := do
  let q ← newPromise
  let h := fun (f : Val) => do return if ← isCallable f then Handler.fn f else Handler.none
  performThen p (← h onF) (← h onR) (some q)
  return .ref q

/-- `thenFinally` / `catchFinally` of `Promise.prototype.finally`: call `onFinally`, then pass the
value (or reason) on once its result settles. -/
def finallyStep (d : Dispatch) (onFinally v : Val) (isCatch : Bool) : JS Val := do
  let r ← callVal0 d onFinally .undef #[]
  let p ← promiseResolve r
  let k ← alloc { kind := .native (if isCatch then "thrower" else "valueThunk") #[v], props := #[] }
  promiseThen p (.ref k) .undef

/-- The `Promise` statics; `none` for other names. -/
def promiseGlobal? (name : String) (args : Array Val) : Option (JS Val) :=
  let a0 := arg args 0
  -- Promise.all / allSettled / race over a library promise constructor (ECMA-262 §27.2.4).
  let combinator (elem : Option String) : JS Val := do
    let p ← newPromise
    let (res, rej, flag) ← resolvingFunctionsF p
    let items ← try (Except.ok <$> iterate a0) catch e => pure (Except.error e)
    match items with
    | .error (.throw e) =>
      if !(← testAndSet flag) then rejectPromise p e
      return .ref p
    | .error other => throw other
    | .ok items =>
    match elem with
    | none =>
      for x in items do
        performThen (← promiseResolve x) (.fn res) (.fn rej) none
      return .ref p
    | some en =>
      let vals ← newArray (items.map fun _ => .undef)
      let remaining ← cellNew (.num 1)
      for h : i in [0:items.size] do
        let q ← promiseResolve items[i]
        let called ← cellNew (.bool false)
        let data := #[vals, .num i.toFloat, remaining, .ref p, flag, called]
        let onF ← alloc { kind := .native en data, props := #[] }
        let onR ← if en == "allSettledResolve" then
            pure (Val.ref (← alloc { kind := .native "allSettledReject" data, props := #[] }))
          else pure rej
        cellSet remaining (.num ((← toNum (← cellGet remaining)) + 1))
        performThen q (.fn (.ref onF)) (.fn onR) none
      let n ← toNum (← cellGet remaining)
      cellSet remaining (.num (n - 1))
      if n - 1 == 0 then
        if !(← testAndSet flag) then resolvePromise p vals
      return .ref p
  match name with
  | "Promise.resolve" => some do return .ref (← promiseResolve a0)
  | "Promise.reject" => some do let p ← newPromise; rejectPromise p a0; return .ref p
  | "Promise.all" => some (combinator (some "allResolve"))
  | "Promise.allSettled" => some (combinator (some "allSettledResolve"))
  | "Promise.race" => some (combinator none)
  | _ => none

/-- An exception nothing caught, thrown by a task of program instance `i`: the instance's crash,
if it has one (a spawned child dies of it), else the program's `uncaughtException`. -/
def routeUncaught (d : Dispatch) (i : Nat) (e : Val) : JS Unit := do
  let hp : Heap ← get
  match (if i == 0 then none else hp.crashers.find? (·.1 == i)) with
  | some (_, fn) =>
    try discard (callVal0 d fn .undef #[e]) catch
      | .throw e2 => modify fun (h : Heap) => { h with uncaught := h.uncaught.push e2 }
      | other => throw other
  | none => modify fun (h : Heap) => { h with uncaught := h.uncaught.push e }
where discard {β} (m : JS β) : JS Unit := do let _ ← m

/-- Call any callable value. -/
def callVal (d : Dispatch) (f this : Val) (args : Array Val) : JS Val := do
  match f with
  | .ref a =>
    match (← load a).kind with
    -- A `queueMicrotask` callback, run in the instance that queued it: what it throws is
    -- uncaught there.
    | .native "instTask" #[fn, .num i] =>
      let i := i.toUInt64.toNat
      let outer := (← get).inst
      modify fun h => { h with inst := i }
      try discard (callVal0 d fn .undef #[]) catch
        | .throw e => modify (fun h => { h with inst := outer }) *> routeUncaught d i e
        | other => throw other
      modify fun h => { h with inst := outer }
      return .undef
    | .native "thenFinally" #[onFinally] => finallyStep d onFinally (arg args 0) false
    | .native "catchFinally" #[onFinally] => finallyStep d onFinally (arg args 0) true
    -- `Function.prototype.bind`'s result: target, `this`, bound arguments.
    | .native "bound" data => callVal0 d (data[0]?.getD .undef) (data[1]?.getD .undef) (data.extract 2 data.size ++ args)
    | _ => callVal0 d f this args
  | .ext name =>
    if name.startsWith "global:" then
      if let some run := promiseGlobal? (name.drop 7).toString args then return ← run
    callVal0 d f this args
  | _ => callVal0 d f this args

def newClosure (fid : Nat) (captured : Array Val) : JS Val :=
  return .ref (← alloc { kind := .closure fid captured, props := #[] })

/-- An ordinary `function` (not arrow, method, async or generator): a closure with its own
non-enumerable `prototype`, a fresh object whose non-enumerable `constructor` is the function.
`new` constructs only a closure that has one. -/
def newFunction (fid : Nat) (captured : Array Val) : JS Val := do
  let f ← alloc { kind := .closure fid captured, props := #[] }
  let p ← alloc { kind := .plain, props := #[], hidden := #[(Str.ofString "constructor", .data (.ref f))] }
  store f { (← load f) with hidden := #[(Str.ofString "prototype", .data (.ref p))] }
  return .ref f

/-- `new Promise(executor)`. -/
def newPromiseWith (d : Dispatch) (executor : Val) : JS Val := do
  if !(← isCallable executor) then typeError "Promise resolver is not a function"
  let p ← newPromise
  let (res, rej) ← resolvingFunctions p
  try discard (callVal d executor .undef #[res, rej]) catch
    | .throw e => discard (callVal0 d rej .undef #[e])
    | other => throw other
  return .ref p

/-! ## Properties through getters and setters -/

/-- The reserved id a linked program's dispatch answers with a function's `length` (the
function's id is the first argument). -/
def arityFid : Nat := 1152921504606846977

/-- The reserved id a linked program's dispatch answers with a function's `name`. -/
def nameFid : Nat := 1152921504606846978

def fidArg (args : Array Val) : Nat :=
  match args[0]? with
  | some (Val.num f) => f.toUInt64.toNat
  | _ => 0

def getPropD (d : Dispatch) (v : Val) (k : Key) : JS Val := do
  if k == Str.ofString "length" then
    if let .ref a := v then
      if let .closure fid _ := (← load a).kind then
        return ← d arityFid .undef #[] #[.num (Float.ofNat fid)]
  if k == Str.ofString "name" then
    if let .ref a := v then
      let o ← load a
      if let .closure fid _ := o.kind then
        -- An own `name` (set by `Object.defineProperty`) first.
        if o.props.all (·.1 != k) && o.hidden.all (·.1 != k) then
          return ← d nameFid .undef #[] #[.num (Float.ofNat fid)]
  getPropWith (fun g recv => callVal d g recv #[]) v k

def getVD (d : Dispatch) (v k : Val) : JS Val := do getPropD d v (← toKey k)

def putPropD (d : Dispatch) (v : Val) (k : Key) (x : Val) : JS Unit :=
  putPropWith (fun s recv x => discard (callVal d s recv #[x])) v k x

def putVD (d : Dispatch) (v k x : Val) : JS Unit := do putPropD d v (← toKey k) x

/-! ## Strings -/

def strIndexOf (s t : Str) (from_ : Nat) : Option Nat := Id.run do
  if t.size == 0 then return some (min from_ s.size)
  for i in [from_:s.size + 1] do
    if i + t.size ≤ s.size && s.extract i (i + t.size) == t then return some i
  return none

def strSplit (s sep : Str) : Array Str := Id.run do
  if sep.isEmpty then return s.map (#[·])
  let mut out : Array Str := #[]
  let mut start := 0
  let mut i := 0
  -- at most `s.size + 1` rounds (a bounded `for`, not `while`, so the kernel can evaluate it)
  for _ in [0:s.size + 1] do
    if !(i + sep.size ≤ s.size) then break
    if s.extract i (i + sep.size) == sep then
      out := out.push (s.extract start i); i := i + sep.size; start := i
    else i := i + 1
  return out.push (s.extract start s.size)

def clampIdx (f : Float) (len : Nat) : Nat :=
  if f.isNaN then 0 else
  let l := len.toFloat
  let r := if f < 0 then max 0 (l + f.ceilK) else min l f.floorK
  r.toUInt64.toNat

def asciiMap (s : Str) (f : Nat → Nat) : JS Str :=
  if s.any (·.toNat > 127) then unsup "case mapping of non-ASCII" else return s.map (fun u => (f u.toNat).toUInt16)

def strMethod (s : Str) (m : String) (args : Array Val) : JS Val := do
  let a0 := arg args 0; let a1 := arg args 1
  match m with
  | "slice" =>
    let st := clampIdx (← if a0 matches .undef then pure 0 else toNum a0) s.size
    let en ← if a1 matches .undef then pure (s.size) else do pure (clampIdx (← toNum a1) s.size)
    return .str (s.extract st en)
  -- Annex B `substr(start, length)`: a negative start counts from the end.
  | "substr" =>
    let st := clampIdx (← if a0 matches .undef then pure 0 else toNum a0) s.size
    let room := s.size - st
    let len ← if a1 matches .undef then pure room else do
      let l ← toNum a1
      pure (if l.isNaN || l ≤ 0 then 0 else if l ≥ room.toFloat then room else l.floorK.toUInt64.toNat)
    return .str (s.extract st (st + len))
  | "substring" =>
    let f := fun (v : Val) => do let x ← toNum v; return (if x.isNaN || x < 0 then 0 else (min x s.size.toFloat).floorK.toUInt64.toNat)
    let st ← f a0
    let en ← if a1 matches .undef then pure s.size else f a1
    return .str (s.extract (min st en) (max st en))
  | "indexOf" =>
    let t ← toStr a0
    let fr ← if a1 matches .undef then pure (0) else do pure (clampIdx (← toNum a1) s.size)
    return .num (match strIndexOf s t fr with | some i => i.toFloat | none => -1)
  | "lastIndexOf" =>
    let t ← toStr a0
    let p ← if a1 matches .undef then pure (0.0 / 0.0) else toNum a1
    let start := if p.isNaN then s.size else min s.size (if p < 0 then 0 else p.floorK.toUInt64.toNat)
    let mut found : Float := -1
    for k in [0:start + 1] do
      let i := start - k
      if i + t.size ≤ s.size && s.extract i (i + t.size) == t then
        found := i.toFloat
        break
    return .num found
  | "includes" => return .bool (strIndexOf s (← toStr a0) 0).isSome
  | "startsWith" =>
    let t ← toStr a0
    let p ← if a1 matches .undef then pure (0) else do pure (clampIdx (← toNum a1) s.size)
    return .bool (s.extract p (p + t.size) == t && p + t.size ≤ s.size)
  | "endsWith" =>
    let t ← toStr a0
    let e ← if a1 matches .undef then pure (s.size) else do pure (clampIdx (← toNum a1) s.size)
    return .bool (t.size ≤ e && s.extract (e - t.size) e == t)
  | "trim" => return .str s.trim
  | "trimStart" | "trimLeft" => return .str (s.toList.dropWhile isWs).toArray
  | "trimEnd" | "trimRight" => return .str ((s.toList.reverse.dropWhile isWs).reverse).toArray
  | "toLowerCase" => return .str (← asciiMap s fun n => if 65 ≤ n && n ≤ 90 then n + 32 else n)
  | "toUpperCase" => return .str (← asciiMap s fun n => if 97 ≤ n && n ≤ 122 then n - 32 else n)
  | "split" =>
    match a0 with
    | .str sep =>
      if !(a1 matches .undef) then unsup "split with a limit" else
      newArray ((strSplit s sep).map .str)
    | _ => unsup "split by a non-string"
  | "charAt" =>
    let i ← toNum a0
    let i := if i.isNaN then 0 else i.floorK
    return .str (if 0 ≤ i && i < s.size.toFloat then #[s[i.toUInt64.toNat]!] else #[])
  | "charCodeAt" =>
    let i ← toNum a0
    let i := if i.isNaN then 0 else i.floorK
    return .num (if 0 ≤ i && i < s.size.toFloat then s[i.toUInt64.toNat]!.toNat.toFloat else 0.0 / 0.0)
  -- The code point at a UTF-16 index: a surrogate pair read as one; `undefined` out of range.
  | "codePointAt" =>
    let x ← toNum a0
    let i := if x.isNaN then 0 else if x < 0 then -((-x).floorK) else x.floorK
    if i < 0 || i ≥ s.size.toFloat then return .undef
    let k := i.toUInt64.toNat
    let hi := s[k]!.toNat
    if 0xD800 ≤ hi && hi ≤ 0xDBFF && k + 1 < s.size then
      let lo := s[k + 1]!.toNat
      if 0xDC00 ≤ lo && lo ≤ 0xDFFF then
        return .num ((hi - 0xD800) * 0x400 + (lo - 0xDC00) + 0x10000).toFloat
    return .num hi.toFloat
  | "repeat" =>
    let n ← toNum a0
    if n < 0 || n.isInf then typeError "RangeError" else
    let k := n.floorK.toUInt64.toNat
    if k * s.size > 536870888 then unsup "repeat past the maximum string length" else
    return .str ((List.replicate k s).foldl (· ++ ·) #[])
  | "padStart" | "padEnd" =>
    let target := (← toNum a0)
    let fill ← if a1 matches .undef then pure (Str.ofString " ") else toStr a1
    if target.isNaN || target ≤ s.size.toFloat || fill.isEmpty then return .str s else
    let need := target.floorK.toUInt64.toNat - s.size
    let pad := ((List.replicate (need / fill.size + 1) fill).foldl (· ++ ·) #[]).extract 0 need
    return .str (if m == "padStart" then pad ++ s else s ++ pad)
  | "concat" => do
    let mut out := s
    for a in args do out := out ++ (← toStr a)
    return .str out
  | "replace" | "replaceAll" =>
    match a0, a1 with
    | .str pat, .str rep =>
      if rep.contains 36 then unsup "replacement with $ patterns" else
      if m == "replace" then
        match strIndexOf s pat 0 with
        | some i => return .str (s.extract 0 i ++ rep ++ s.extract (i + pat.size) s.size)
        | none => return .str s
      else if pat.isEmpty then unsup "replaceAll with an empty pattern"
      else return .str ((strSplit s pat).foldl (fun acc part => if acc.isEmpty then part else acc ++ rep ++ part) #[] |> fun r =>
        -- foldl above drops a leading empty part; rebuild exactly
        let parts := strSplit s pat
        parts.toList.tail.foldl (fun acc p => acc ++ rep ++ p) parts[0]!)
    | _, _ => unsup s!"{m} with a regex or a function"
  | "toString" | "valueOf" => return .str s
  | _ => unsup s!"String.prototype.{m}"

/-! ## Arrays -/

def setElems (a : Ref) (o : Obj) (xs : Array Val) : JS Unit :=
  store a { o with props := xs.mapIdx fun i v => (keyOfNat i, v) }

/-- `push` onto an array holding only its elements (its last key is its last index): appended in
place, without rebuilding the element list. `none`: not such an array. The object is loaded
here, not passed in, so no caller keeps it shared while it grows. -/
def arrayPush? (a : Ref) (args : Array Val) : JS (Option Val) := do
  let o ← load a
  let n := o.props.size
  let ok := o.kind matches .array && (n == 0 || o.props[n - 1]!.1 == keyOfNat (n - 1))
  if !ok then return none
  modifyObj a fun o => { o with props := args.foldl (fun ps v => ps.push (keyOfNat ps.size, v)) o.props }
  return some (.num (n + args.size).toFloat)

def arrMethod (d : Dispatch) (a : Ref) (o : Obj) (m : String) (args : Array Val) : JS Val := do
  let xs := arrayElems o
  let a0 := arg args 0; let a1 := arg args 1
  let cb := fun (x : Val) (i : Nat) => callVal d a0 .undef #[x, .num i.toFloat, .ref a]
  if m == "fill" then
    -- the holes of `new Array(n)` count as elements here
    let len := match o.hidden.find? (·.1 == Str.ofString "length") with
      | some (_, .data (.num n)) => n.toUInt64.toNat
      | _ => xs.size
    let xs := if hasHoles o then Array.replicate len Val.undef else xs
    let st ← if a1 matches .undef then pure 0 else do pure (clampIdx (← toNum a1) len)
    let en ← if arg args 2 matches .undef then pure len else do pure (clampIdx (← toNum (arg args 2)) len)
    if hasHoles o && (st != 0 || en != len) then unsup "filling part of an array with holes"
    let o := { o with hidden := o.hidden.filter (·.1 != Str.ofString "length") }
    setElems a o (xs.mapIdx fun i x => if st ≤ i && i < en then a0 else x)
    return .ref a
  if hasHoles o then unsup s!"Array.prototype.{m} on an array with holes"
  match m with
  | "push" => setElems a o (xs ++ args); return .num (xs.size + args.size).toFloat
  | "pop" => if xs.isEmpty then return .undef else do setElems a o xs.pop; return xs.back!
  | "shift" => if xs.isEmpty then return .undef else do setElems a o (xs.extract 1 xs.size); return xs[0]!
  | "unshift" => setElems a o (args ++ xs); return .num (xs.size + args.size).toFloat
  | "sort" | "toSorted" =>
    -- Stable (insertion sort); `undefined` last; without a comparator, by string code units.
    let before (x y : Val) : JS Bool := do
      match x, y with
      | .undef, _ => return false
      | _, .undef => return true
      | _, _ =>
        if a0 matches .undef then return (← toStr x) < (← toStr y)
        let r ← toNum (← callVal d a0 .undef #[x, y])
        return r < 0
    let mut out : Array Val := #[]
    for x in xs do
      let mut i := out.size
      for _ in [0:out.size] do
        if i == 0 then break
        if ← before x out[i - 1]! then i := i - 1 else break
      out := out.insertIdx! i x
    if m == "sort" then
      setElems a o out
      return .ref a
    newArray out
  | "splice" =>
    let st ← if a0 matches .undef then pure 0 else do pure (clampIdx (← toNum a0) xs.size)
    let n ← if args.size < 2 then pure (xs.size - st) else do
      let c ← toNum a1
      pure (if c.isNaN || c < 0 then 0 else min (xs.size - st) c.floor.toUInt64.toNat)
    setElems a o (xs.extract 0 st ++ args.extract 2 args.size ++ xs.extract (st + n) xs.size)
    newArray (xs.extract st (st + n))
  | "slice" =>
    let st ← if a0 matches .undef then pure (0) else do pure (clampIdx (← toNum a0) xs.size)
    let en ← if a1 matches .undef then pure (xs.size) else do pure (clampIdx (← toNum a1) xs.size)
    newArray (xs.extract st en)
  | "concat" => do
    let mut out := xs
    for v in args do
      match v with
      | .ref b => do let ob ← load b; if ob.kind matches .array then out := out ++ arrayElems ob else out := out.push v
      | _ => out := out.push v
    newArray out
  | "join" => do
    let sep ← if a0 matches .undef then pure (Str.ofString ",") else toStr a0
    let mut out : Str := #[]
    for h : i in [0:xs.size] do
      if i > 0 then out := out ++ sep
      match xs[i] with
      | .undef | .null => pure ()
      | v => out := out ++ (← toStr v)
    return .str out
  | "indexOf" => return .num (match (← findIdxVal xs a0) with | some i => i.toFloat | none => -1)
  | "includes" => return .bool (← containsVal xs a0)
  | "map" => do
    let mut out := #[]
    for h : i in [0:xs.size] do out := out.push (← cb xs[i] i)
    newArray out
  | "filter" => do
    let mut out := #[]
    for h : i in [0:xs.size] do if truthy (← cb xs[i] i) then out := out.push xs[i]
    newArray out
  | "forEach" => do
    for h : i in [0:xs.size] do discard (cb xs[i] i)
    return .undef
  | "some" => do
    for h : i in [0:xs.size] do if truthy (← cb xs[i] i) then return .bool true
    return .bool false
  | "every" => do
    for h : i in [0:xs.size] do if !truthy (← cb xs[i] i) then return .bool false
    return .bool true
  | "find" => do
    for h : i in [0:xs.size] do if truthy (← cb xs[i] i) then return xs[i]
    return .undef
  | "findIndex" => do
    for h : i in [0:xs.size] do if truthy (← cb xs[i] i) then return .num i.toFloat
    return .num (-1)
  | "flatMap" => do
    let mut out := #[]
    for h : i in [0:xs.size] do
      match ← cb xs[i] i with
      | .ref b => do let ob ← load b; if ob.kind matches .array then out := out ++ arrayElems ob else out := out.push (.ref b)
      | v => out := out.push v
    newArray out
  | "reduce" => do
    if args.size < 2 && xs.isEmpty then typeError "reduce of empty array" else
    let (start, acc0) := if args.size ≥ 2 then (0, a1) else (1, xs[0]!)
    let mut acc := acc0
    for h : i in [start:xs.size] do acc ← callVal d a0 .undef #[acc, xs[i], .num i.toFloat, .ref a]
    return acc
  | "reverse" => setElems a o xs.reverse; return .ref a
  | "flat" => do
    if !(a0 matches .undef) && !(← strictEq a0 (.num 1)) then unsup "flat with a depth other than 1" else
    let mut out := #[]
    for v in xs do
      match v with
      | .ref b => do let ob ← load b; if ob.kind matches .array then out := out ++ arrayElems ob else out := out.push v
      | _ => out := out.push v
    newArray out
  | "at" => do
    let f ← toNum a0
    let i : Int := if f.isNaN then 0 else if f < 0 then -((-f).floor.toUInt64.toNat : Int) else (f.floor.toUInt64.toNat : Int)
    let j := if i < 0 then (xs.size : Int) + i else i
    return if j < 0 then .undef else xs[j.toNat]?.getD .undef
  | "findLast" => do
    for k in [0:xs.size] do
      let i := xs.size - 1 - k
      if truthy (← cb xs[i]! i) then return xs[i]!
    return .undef
  | "findLastIndex" => do
    for k in [0:xs.size] do
      let i := xs.size - 1 - k
      if truthy (← cb xs[i]! i) then return .num i.toFloat
    return .num (-1)
  | "lastIndexOf" => do
    for k in [0:xs.size] do
      let i := xs.size - 1 - k
      if ← strictEq xs[i]! a0 then return .num i.toFloat
    return .num (-1)
  | "keys" => newIter ((List.range xs.size).toArray.map fun i => .num i.toFloat)
  | "values" => newIter xs
  | "entries" => do
    let mut out := #[]
    for h : i in [0:xs.size] do out := out.push (← newArray #[.num i.toFloat, xs[i]])
    newIter out
  | _ => unsup s!"Array.prototype.{m}"

/-! ## Map and Set (iteration results are iterators over a snapshot) -/

def mapMethod (a : Ref) (o : Obj) (es : Array (Val × Val)) (m : String) (args : Array Val) : JS Val := do
  let k := arg args 0
  let idx ← do
    let mut r := none
    for h : i in [0:es.size] do if ← sameValueZero es[i].1 k then r := some i; break
    pure r
  if isWeak o then
    unless ["get", "set", "has", "delete"].contains m do unsup s!"WeakMap.prototype.{m}"
    if m == "set" && !(k matches .ref _) then typeError "Invalid value used as weak map key"
  match m with
  | "get" => return match idx with | some i => es[i]!.2 | none => .undef
  | "has" => return .bool idx.isSome
  | "set" =>
    let es' := match idx with | some i => es.set! i (k, arg args 1) | none => es.push (k, arg args 1)
    store a { o with kind := .map es' }; return .ref a
  | "delete" =>
    match idx with
    | some i => store a { o with kind := .map (es.eraseIdx! i) }; return .bool true
    | none => return .bool false
  | "clear" => store a { o with kind := .map #[] }; return .undef
  | "keys" => newIter (es.map (·.1))
  | "values" => newIter (es.map (·.2))
  | "entries" => do newIter (← es.mapM fun (k, v) => newArray #[k, v])
  | _ => unsup s!"Map.prototype.{m}"

def setMethod (a : Ref) (o : Obj) (es : Array Val) (m : String) (args : Array Val) : JS Val := do
  let k := arg args 0
  let idx ← do
    let mut r := none
    for h : i in [0:es.size] do if ← sameValueZero es[i] k then r := some i; break
    pure r
  if isWeak o then
    unless ["add", "has", "delete"].contains m do unsup s!"WeakSet.prototype.{m}"
    if m == "add" && !(k matches .ref _) then typeError "Invalid value used in weak set"
  match m with
  | "has" => return .bool idx.isSome
  | "add" =>
    if idx.isNone then store a { o with kind := .set (es.push k) }
    return .ref a
  | "delete" =>
    match idx with
    | some i => store a { o with kind := .set (es.eraseIdx! i) }; return .bool true
    | none => return .bool false
  | "clear" => store a { o with kind := .set #[] }; return .undef
  | "values" | "keys" => newIter es
  | "entries" => do newIter (← es.mapM fun k => newArray #[k, k])
  | _ => unsup s!"Set.prototype.{m}"

/-- `map.forEach(f, thisArg)` and `set.forEach(f, thisArg)`: `f(value, key, collection)` for each
entry, the live entries in insertion order, as the spec's walk over a list with holes: an entry
deleted before its turn is skipped, one added by `f` is visited, a key deleted and added again
is a new entry at the end. The walk's place is the keys visited so far: the next entry is the
first one not visited, where a visited key found after a later-visited one was added again. -/
def mapSetForEach (d : Dispatch) (a : Ref) (args : Array Val) : JS Val := do
  let f := arg args 0
  unless ← isCallable f do unsup "Map/Set forEach of a value that is not a function"
  let entries : JS (Array (Val × Val)) := do
    match (← load a).kind with
    | .map es => return es
    | .set es => return es.map fun k => (k, k)
    | _ => return #[]
  let mut seen : Array Val := #[]
  -- (A walk is bounded: each step visits one entry, and entries are added only by `f`.)
  for _ in [0:1000000] do
    let es ← entries
    let mut next : Option (Val × Val) := none
    let mut last : Nat := 0
    for (k, v) in es do
      let mut at_ : Option Nat := none
      -- its latest visit
      for j in [0:seen.size] do
        if ← strictEq k seen[j]! then at_ := some j
      match at_ with
      | some j =>
        if j + 1 ≥ last then last := j + 1
        else
          next := some (k, v)
          break
      | none =>
        next := some (k, v)
        break
    match next with
    | some (k, v) =>
      seen := seen.push k
      discard (callVal d f (arg args 1) #[v, k, .ref a])
    | none => return .undef
  unsup "Map/Set forEach past the loop bound"

/-- The built-in `Set.prototype` / `Map.prototype` method `m` on the collection at `a`. -/
def setMapBuiltin (d : Dispatch) (a : Ref) (m : String) (args : Array Val) : JS Val := do
  let o ← load a
  if m == "forEach" && !isWeak o then return ← mapSetForEach d a args
  match o.kind with
  | .map es => mapMethod a o es m args
  | .set es => setMethod a o es m args
  | _ => unsup s!"{m} of a value that is not a Map or Set"

/-- `recv.m(...args)` for everything except regular expressions (see `JsLean.Methods`). -/
def callMethodBase (d : Dispatch) (recv : Val) (m : String) (args : Array Val) : JS Val := do
  match recv with
  | .str s => strMethod s m args
  | .ref a =>
    match ← lookupSlot a (Str.ofString m) with
    | some (.data f) => callVal d f recv args
    | some (.accessor g _) =>
      if g matches .undef then typeError s!"{m} is not a function"
      callVal d (← callVal d g recv #[]) recv args
    | none =>
      let o ← load a
      match o.kind with
      | .array => arrMethod d a o m args
      | .map _ | .set _ =>
        -- A method the program replaced on `Set.prototype` / `Map.prototype` (a test's mock).
        let proto := if o.kind matches .set _ then "Set.prototype." else "Map.prototype."
        let gs := (← get).globals
        match (if isWeak o then none else gs.find? (·.1 == proto ++ m)) with
        | some (_, f) => callVal d f recv args
        | none => setMapBuiltin d a m args
      | .promise .. =>
        match m with
        | "then" => promiseThen a (arg args 0) (arg args 1)
        | "catch" => promiseThen a .undef (arg args 0)
        | "finally" =>
          let f := arg args 0
          if !(← isCallable f) then promiseThen a f f else
          let tf ← alloc { kind := .native "thenFinally" #[f], props := #[] }
          let cf ← alloc { kind := .native "catchFinally" #[f], props := #[] }
          promiseThen a (.ref tf) (.ref cf)
        | _ => if protoNames.contains m then unsup s!"Object.prototype.{m}" else typeError s!"{m} is not a function"
      | .closure .. | .native .. | .classCtor .. =>
        match m with
        | "call" => callVal d recv (arg args 0) (args.extract 1 args.size)
        | "apply" =>
          let xs ← match arg args 1 with
            | .undef | .null => pure #[]
            | .ref b => do
              let o ← load b
              if o.kind matches .array then pure (arrayElems o) else unsup "apply with an array-like"
            | _ => typeError "CreateListFromArrayLike called on non-object"
          callVal d recv (arg args 0) xs
        | "bind" =>
          return .ref (← alloc { kind := .native "bound" (#[recv, arg args 0] ++ args.extract 1 args.size), props := #[] })
        | _ => unsup s!"Function.prototype.{m}"
      | _ => if protoNames.contains m then unsup s!"Object.prototype.{m}" else typeError s!"{m} is not a function"
  | .ext n =>
    if n.startsWith opaqueStackPrefix then unsup s!"method {m} of an error's stack"
    callVal d (.ext (n ++ "." ++ m)) recv args
  | .undef | .null => typeError s!"cannot read {m}"
  | _ => unsup s!"method {m} of a primitive"

/-- Size or other built-in getters that are not own properties. -/
def builtinGet (v : Val) (k : String) : JS Val := do
  match v with
  | .ref a =>
    let o ← load a
    match o.kind, k with
    | .map es, "size" => if isWeak o then return .undef else return .num es.size.toFloat
    | .set es, "size" => if isWeak o then return .undef else return .num es.size.toFloat
    | _, _ => getProp v (Str.ofString k)
  | _ => getProp v (Str.ofString k)

/-- `builtinGet` that calls getters. -/
def builtinGetD (d : Dispatch) (v : Val) (k : String) : JS Val := do
  match v with
  | .ref a =>
    let o ← load a
    match o.kind, k with
    | .map es, "size" => if isWeak o then return .undef else return .num es.size.toFloat
    | .set es, "size" => if isWeak o then return .undef else return .num es.size.toFloat
    | _, _ => getPropD d v (Str.ofString k)
  | _ => getPropD d v (Str.ofString k)

/-- SerializeJSONProperty with a replacer and indentation (ECMA-262 §25.5.2.2): `toJSON`, then
the replacer function called on the holder, then the value; an array replacer lists the keys of
objects. `none`: the property is left out. -/
def jsonSerialize (d : Dispatch) (replacer : Val) (keys : Option (Array Str)) (gap : Str) :
    Nat → Str → Val → Str → Val → JS (Option Str)
  | 0, _, _, _, _ => unsup "JSON.stringify nesting"
  | n + 1, indent, holder, key, value => do
    let mut v := value
    if let .ref a := v then
      if (← lookupSlot a (Str.ofString "toJSON")).isSome then
        let f ← getProp v (Str.ofString "toJSON")
        if ← isCallable f then v ← callVal d f v #[.str key]
    if ← isCallable replacer then v ← callVal d replacer holder #[.str key, v]
    match v with
    | .ref a =>
      let o ← load a
      let inner := indent ++ gap
      let sep : Str := if gap.isEmpty then #[44] else #[44, 10] ++ inner
      let open_ : Str := if gap.isEmpty then #[] else #[10] ++ inner
      let close : Str := if gap.isEmpty then #[] else #[10] ++ indent
      match o.kind with
      | .array =>
        let xs := arrayElems o
        if xs.isEmpty then return some (Str.ofString "[]")
        let mut parts : Array Str := #[]
        for h : i in [0:xs.size] do
          let k := Str.ofString (toString i)
          parts := parts.push ((← jsonSerialize d replacer keys gap n inner v k xs[i]).getD (Str.ofString "null"))
        let body := parts.foldl (fun (acc : Str) p => if acc.isEmpty then p else acc ++ sep ++ p) #[]
        return some (#[91] ++ open_ ++ body ++ close ++ #[93])
      | .plain | .error _ =>
        if o.enumAccessors then unsup "JSON.stringify of an object with an accessor"
        let props : Array (Str × Val) := if o.kind matches .error _ then #[] else o.props
        let ks : Array Str := match keys with
          | some ks => ks.filter fun k => props.any fun p => p.1 == k
          | none => props.map fun p => p.1
        let colon : Str := if gap.isEmpty then #[58] else #[58, 32]
        let mut parts : Array Str := #[]
        for k in ks do
          let x := (props.find? (·.1 == k)).map (·.2) |>.getD .undef
          if let some sv ← jsonSerialize d replacer keys gap n inner v k x then
            parts := parts.push (jsonQuote k ++ colon ++ sv)
        if parts.isEmpty then return some (Str.ofString "{}")
        let body := parts.foldl (fun (acc : Str) p => if acc.isEmpty then p else acc ++ sep ++ p) #[]
        return some (#[123] ++ open_ ++ body ++ close ++ #[125])
      | _ => jsonStringify 64 v
    | w => jsonStringify 64 w

/-- `JSON.stringify(value, replacer, space)` with a replacer or a space. -/
def jsonStringifyWith (d : Dispatch) (args : Array Val) : JS Val := do
  let replacer := arg args 1
  let keys ← match replacer with
    | .ref a => do
      let o ← load a
      if o.kind matches .array then
        let mut ks : Array Str := #[]
        for x in arrayElems o do
          match x with
          | .str s => if !ks.contains s then ks := ks.push s
          | .num _ => let s ← toStr x; if !ks.contains s then ks := ks.push s
          | _ => pure ()
        pure (some ks)
      else pure none
    | _ => pure none
  let gap : Str ← match arg args 2 with
    | .num f => pure (Array.replicate (if f.isNaN || f < 1 then 0 else if f > 10 then 10 else f.toUInt64.toNat) 32)
    | .str s => pure (s.extract 0 10)
    | _ => pure #[]
  let holder ← newObject #[(#[], arg args 0)]
  match ← jsonSerialize d replacer keys gap 64 #[] holder #[] (arg args 0) with
  | some s => return .str s
  | none => return .undef

/-- A global function call: the library's, or the caller's (`Ext`). -/
def globalCall (d : Dispatch) (name : String) (args : Array Val) : JS Val :=
  if name == "JSON.stringify" then
    if args.size > 1 then jsonStringifyWith d args
    -- A `toJSON` method (a `Date`) needs calling: the serializer with the dispatch.
    else tryCatch (match pureGlobal? name args with | some run => run | none => jsonStringifyWith d args)
      fun e => match e with
        | .unsup "JSON.stringify calling toJSON" => jsonStringifyWith d args
        | e => throw e
  else
  match pureGlobal? name args with
  | some run => run
  | none => callVal d (.ext ("global:" ++ name)) .undef args

def newBuiltin (name : String) (args : Array Val) : JS Val := do
  match name with
  | "Map" =>
    if args.isEmpty || (arg args 0 matches .undef) then return .ref (← alloc { kind := .map #[], props := #[] })
    let es ← (← iterate (arg args 0)).mapM fun e => do
      return (← getV e (.num 0), ← getV e (.num 1))
    return .ref (← alloc { kind := .map es, props := #[] })
  | "Set" =>
    if args.isEmpty || (arg args 0 matches .undef) then return .ref (← alloc { kind := .set #[], props := #[] })
    let mut es := #[]
    for v in ← iterate (arg args 0) do
      if !(← containsVal es v) then es := es.push v
    return .ref (← alloc { kind := .set es, props := #[] })
  | "Array" =>
    match args with
    | #[.num n] =>
      if n.isNaN || n < 0 || n.floorK != n || n ≥ 4294967296 then throwVal (← newError "RangeError" (.str (Str.ofString "Invalid array length")))
      if n == 0 then newArray #[]
      else return .ref (← alloc { kind := .array, props := #[], hidden := #[(Str.ofString "length", .data (.num n))] })
    | _ => newArray args
  | "WeakMap" | "WeakSet" =>
    unless args.isEmpty || (arg args 0 matches .undef) do unsup s!"new {name} from entries"
    let kind : Kind := if name == "WeakMap" then .map #[] else .set #[]
    return .ref (← alloc { kind, props := #[], hidden := #[(weakKey, .data (.bool true))] })
  | "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError" => do
    let e ← newError name (arg args 0)
    -- InstallErrorCause: an options object with an own `cause`
    if let .ref o := arg args 1 then
      if (← load o).props.any (·.1 == Str.ofString "cause") then
        putProp e (Str.ofString "cause") (← getProp (.ref o) (Str.ofString "cause"))
    return e
  | _ => unsup s!"new {name}"

def newBuiltinNames : List String := ["Array", "Map", "Set", "WeakMap", "WeakSet", "Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError"]

/-- `new c(...args)`: a translated class, a built-in the library implements, or an import or
untranslated global (`new:<module>#<name>`, `new:global:<name>`, called through `Ext`). -/
def construct (d : Dispatch) (c : Val) (args : Array Val) : JS Val := do
  match c with
  | .ext name =>
    if name.startsWith "global:" then
      let n := (name.drop 7).toString
      if n == "Promise" then return ← newPromiseWith d (arg args 0)
      if newBuiltinNames.contains n then return ← newBuiltin n args
    callVal0 d (.ext ("new:" ++ name)) .undef args
  | .ref a =>
    match (← load a).kind with
    | .classCtor fid cap _ _ => d fid c cap args
    | .closure .. =>
      -- [[Construct]] of an ordinary function (OrdinaryCreateFromConstructor): `this` is an
      -- object inheriting from its `prototype` (an object, else Object.prototype); an object the
      -- call returns replaces it. Arrows, methods, async functions and generators have no
      -- `prototype` and are not constructors.
      match ownSlot (← load a) (Str.ofString "prototype") with
      | none => typeError "not a constructor"
      | some (.accessor ..) => unsup "new on a function whose prototype is an accessor"
      | some (.data pv) =>
        if pv matches .ext _ then unsup "new on a function whose prototype is an import"
        let proto := match pv with | .ref p => some p | _ => none
        let obj ← alloc { kind := .plain, props := #[], proto }
        match ← callVal d c (.ref obj) args with
        | .ref r => return .ref r
        | _ => return .ref obj
    | _ => typeError "not a constructor"
  | _ => typeError "not a constructor"

/-! ## Modules -/

/-- A module's own cells: `let`/`const`/`class` slots start in the dead zone. -/
def ownCells (tdz : Array Bool) : JS (Array Val) :=
  tdz.mapM fun t => if t then cellNewTDZ else cellNew .undef

/-- Record that the untranslated import `name` is `canon` to the platform models. -/
def addExtAlias (name canon : String) : JS Unit :=
  if name == canon then pure () else
  modify fun h => if h.extAliases.any (·.1 == name) then h
    else { h with extAliases := h.extAliases.push (name, canon) }

/-- An untranslated import's cell: the platform's value of `canon` (`node:path#sep` is `"/"`)
when `value?` models it, else `.ext name`. -/
def extCell (value? : String → Option Val) (name canon : String) : JS Val := do
  addExtAlias name canon
  cellNew ((value? canon).getD (.ext name))

/-- A module run on its own: imports are untranslated values named `<specifier>#<local>` (with
`canon`, their `<specifier>#<imported>` names), or the platform's values (`value?`). -/
def standaloneCells (tdz : Array Bool) (imports : Array String) (canon : Array String := #[])
    (value? : String → Option Val := fun _ => none) : JS (Array Val) := do
  let own ← ownCells tdz
  let mut cells := #[]
  for h : i in [0:imports.size] do
    let n := imports[i]
    cells := cells.push (← extCell value? n (canon[i]?.getD n))
  return own ++ cells

/-- Code-unit order of keys (a module namespace lists its exports so). -/
def keyLt (a b : Key) : Bool := Id.run do
  for i in [0:min a.size b.size] do
    if a[i]! != b[i]! then return a[i]!.toNat < b[i]!.toNat
  return a.size < b.size

/-- Insert into a list sorted by `keyLt`, after equal keys. Structural, so the kernel evaluates it
(a theorem's run builds namespaces; `Array.qsort` is well-founded recursion it cannot unfold). -/
def insertByKey (e : Key × Val) : List (Key × Val) → List (Key × Val)
  | [] => [e]
  | x :: xs => if keyLt e.1 x.1 then e :: x :: xs else x :: insertByKey e xs

/-- A module namespace object: each export an enumerable getter reading the exporter's cell
(live), the exports in code-unit order of their names. -/
def newNamespace (entries : Array (String × Val)) : JS Val := do
  let entries := (entries.toList.foldl (fun acc (k, c) => insertByKey (Str.ofString k, c) acc) []).toArray
  let mut hidden := #[]
  for (k, cell) in entries do
    let g ← alloc { kind := .native "nsGet" #[cell], props := #[] }
    hidden := hidden.push (k, Slot.accessor (.ref g) .undef)
  let o : Obj := { kind := .plain, props := #[], hidden, enumAt := hidden.map (·.1, 0),
                   enumAccessors := !hidden.isEmpty }
  return .ref (← alloc o)

/-- What a module's import slot is bound to in a linked program: module `k`'s slot `s` (its own
cell, or with `s` past its own cells, its namespace cell), or an untranslated value. -/
inductive Bound where
  | cell (k s : Nat)
  | ext (name : String) (canon : String := name)

/-- Create the environments of module `mi` and the modules it requests, transitively, that do
not have one yet: own cells, namespace objects, import slots bound to the exporters' cells
(`Heap.modules`, one entry per module, empty until linked), untranslated imports as `extCell` makes them.
Returns the modules linked now.

Modules are named by virtual index: `vmap k` is the index of module `k` in the instance being
linked (`id` for the program itself), and virtual index `v` is a copy of module `v % n`. -/
def linkModules (tdzs : Array (Array Bool)) (imports : Array (Array Bound))
    (namespaces : Array (Array (String × Bound))) (requests : Array (Array Nat)) (mi : Nat)
    (value? : String → Option Val := fun _ => none) (vmap : Nat → Nat := id) : JS (Array Nat) := do
  let n := tdzs.size
  let h ← get
  let mods := if h.modules.size ≥ n then h.modules else Array.replicate n #[]
  -- The modules to link: the request closure of `mi`, minus those linked before.
  let mut seen : Array Nat := #[]
  let mut todo := #[mi]
  let mut fresh : Array Nat := #[]
  -- Each module is pushed once per request of it: the walk ends within edges + 1 steps.
  for _ in [0:requests.foldl (fun t r => t + r.size) (n + 1)] do
    match todo.back? with
    | none => break
    | some v =>
      todo := todo.pop
      if seen.contains v then continue
      seen := seen.push v
      if (mods[v]?.getD #[]).isEmpty then fresh := fresh.push v
      todo := todo ++ (requests[v % n]?.getD #[]).map vmap
  if fresh.isEmpty then return #[]
  let size := fresh.foldl (fun m v => max m (v + 1)) mods.size
  let mods := mods ++ Array.replicate (size - mods.size) #[]
  let mut owns : Array (Array Val) := Array.replicate size #[]
  let mut nss : Array Val := Array.replicate size .undef
  for v in fresh do
    tick
    owns := owns.set! v (← ownCells (tdzs[v % n]?.getD #[]))
    nss := nss.set! v (← cellNew .undef)
  let isFresh (v : Nat) : Bool := fresh.contains v
  let bound (b : Bound) : JS Val := match b with
    | .cell k s => do
      let v := vmap k
      if isFresh v then
        let own := owns[v]?.getD #[]
        if h : s < own.size then return own[s] else return nss[v]?.getD .undef
      else
        let m := mods[v]?.getD #[]
        let own := tdzs[k]?.getD #[]
        if s < own.size then return m[s]?.getD .undef else return m.back?.getD .undef
    | .ext name canon => extCell value? name canon
  for v in fresh do
    let es ← ((namespaces[v % n]?).getD #[]).mapM fun (nm, b) => do return (nm, ← bound b)
    cellSet (nss[v]?.getD .undef) (← newNamespace es)
  let mut mods := mods
  for v in fresh do
    mods := mods.set! v ((owns[v]?.getD #[]) ++ (← ((imports[v % n]?).getD #[]).mapM bound) ++ #[nss[v]?.getD .undef])
  modify fun h =>
    let st := if h.modState.size ≥ size then h.modState else h.modState ++ Array.replicate (size - h.modState.size) 0
    { h with modules := mods, modState := st }
  return fresh

/-- The function id a linked program's dispatch answers by starting a fresh instance of the
program (`Program.spawnD`: arguments the module path and the instance's `process`). -/
def spawnFid : Nat := 1152921504606846976

/-- `Heap.running` while module `m`'s top-level code runs: this plus `m`. -/
def moduleBodyRunning : Nat := 1000000000

/-- Evaluate module `mi` after the modules it requests, depth first in request order, each once;
a module already being evaluated (a cycle) is skipped, as in ECMA-262 InnerModuleEvaluation. -/
def evaluateModules (requests : Array (Array Nat)) (run : Nat → JS Unit) (mi : Nat)
    (vmap : Nat → Nat := id) : JS Unit := do
  let n := requests.size
  let state (m : Nat) : JS Nat := do return ((← get).modState[m]?).getD 0
  let setState (m s : Nat) : JS Unit := modify fun h =>
    let st := if h.modState.size ≤ m then h.modState ++ Array.replicate (m + 1 - h.modState.size) 0 else h.modState
    { h with modState := st.set! m s }
  if (← state mi) != 0 then return
  setState mi 1
  let mut stack : Array (Nat × Nat) := #[(mi, 0)]
  let bound := requests.foldl (fun n r => n + r.size + 1) 1
  for _ in [0:bound] do
    match stack.back? with
    | none => break
    | some (m, i) =>
      let reqs := (requests[m % n]?.getD #[]).map vmap
      if h : i < reqs.size then
        stack := stack.set! (stack.size - 1) (m, i + 1)
        let c := reqs[i]
        if (← state c) == 0 then
          setState c 1
          stack := stack.push (c, 0)
      else
        stack := stack.pop
        tick
        -- While a module's top-level code runs, `running` names the module (diagnostics).
        modify fun h => { h with running := moduleBodyRunning + m }
        run m
        modify fun h => { h with running := 0 }
        setState m 2

end JsLean
