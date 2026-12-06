import JsLean.Core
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

/-! ## JSON.stringify (no replacer) -/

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

/-- `JSON.stringify(v, null, space)`; `none` is `undefined` (functions, undefined). `gap` is the
indentation unit (empty: no line breaks), `ind` the current indentation (ECMA-262
SerializeJSONObject / SerializeJSONArray). -/
def jsonStringifyG (gap : Str) : Nat → Str → Val → JS (Option Str)
  | 0, _, _ => unsup "JSON.stringify nesting"
  | _, _, .undef => return none
  | _, _, .null => return some (Str.ofString "null")
  | _, _, .bool b => return some (Str.ofString (if b then "true" else "false"))
  | _, _, .num f => if f.isNaN || f.isInf then return some (Str.ofString "null") else some <$> toStr (.num f)
  | _, _, .str s => return some (jsonQuote s)
  | _, _, .ext _ => unsup "JSON.stringify of an import"
  | n + 1, ind, .ref a => do
    let o ← load a
    let ind' := ind ++ gap
    -- the separator between members, and the text around them
    let sep : Str := if gap.isEmpty then #[44] else #[44, 10] ++ ind'
    let wrap (op cl : UInt16) (parts : Array Str) : Str :=
      if parts.isEmpty then #[op, cl]
      else if gap.isEmpty then (parts.foldl (fun (acc : Str × Bool) p => (if acc.2 then acc.1 ++ sep ++ p else acc.1 ++ p, true)) (#[op], false)).1.push cl
      else ((parts.foldl (fun (acc : Str × Bool) p => (if acc.2 then acc.1 ++ sep ++ p else acc.1 ++ p, true)) (#[op, 10] ++ ind', false)).1 ++ #[10] ++ ind).push cl
    match o.kind with
    | .native n _ => if n.startsWith "host:" then unsup "JSON.stringify of a platform object" else return none
    | .closure .. => return none
    | .array => do
      if hasHoles o then unsup "JSON.stringify of an array with holes"
      let mut parts : Array Str := #[]
      for x in arrayElems o do
        parts := parts.push ((← jsonStringifyG gap n ind' x).getD (Str.ofString "null"))
      return some (wrap 91 93 parts)
    | .plain => do
      if o.enumAccessors then unsup "JSON.stringify of an object with an accessor"
      if (← lookupSlot a (Str.ofString "toJSON")).isSome then unsup "JSON.stringify calling toJSON"
      let mut parts : Array Str := #[]
      for (k, v) in o.props do
        if let some sv := ← jsonStringifyG gap n ind' v then
          parts := parts.push (jsonQuote k ++ (if gap.isEmpty then #[58] else #[58, 32]) ++ sv)
      return some (wrap 123 125 parts)
    | .error _ => return some (Str.ofString "{}")
    | _ => unsup "JSON.stringify of a built-in object"

/-- `JSON.stringify(v)`; `none` is `undefined` (functions, undefined). -/
def jsonStringify (n : Nat) (v : Val) : JS (Option Str) := jsonStringifyG #[] n #[] v

/-- The gap of `JSON.stringify`'s `space` argument: up to 10 spaces, or the first 10 code units. -/
def jsonGap : Val → JS Str
  | .num f => do
    let k := if f.isNaN || f < 1 then 0 else if f ≥ 10 then 10 else f.floorK.toUInt64.toNat
    return Array.replicate k 32
  | .str s => return s.extract 0 10
  | .undef | .null | .bool _ => return #[]
  | _ => unsup "JSON.stringify with an object as space"

/-! ## Globals the library implements (no callbacks needed) -/

def pureGlobal? (name : String) (args : Array Val) : Option (JS Val) :=
  let a0 := arg args 0
  match name with
  | "Object.keys" | "Object.values" | "Object.entries" => some do
    match a0 with
    | .ref a => do
      let o ← load a
      if o.enumAccessors then unsup s!"{name} of an object with an accessor"
      match name with
      | "Object.keys" => newArray (o.props.map (.str ·.1))
      | "Object.values" => newArray (o.props.map (·.2))
      | _ => do newArray (← o.props.mapM fun (k, v) => newArray #[.str k, v])
    | _ => unsup s!"{name} of a primitive"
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
  | "Number" => some do return .num (← if args.isEmpty then pure 0 else toNum a0)
  | "String" => some do return .str (← if args.isEmpty then pure #[] else toStr a0)
  | "Boolean" => some do return .bool (truthy a0)
  | "JSON.stringify" => some do
    unless arg args 1 matches .undef | .null do unsup "JSON.stringify with a replacer"
    match ← jsonStringifyG (← jsonGap (arg args 2)) 64 #[] a0 with
    | some s => return .str s
    | none => return .undef
  | "Number.isInteger" => some do match a0 with | .num f => return .bool (!f.isInf && !f.isNaN && f.floorK == f) | _ => return .bool false
  | "Number.isFinite" => some do match a0 with | .num f => return .bool (!f.isInf && !f.isNaN) | _ => return .bool false
  | "Number.isNaN" => some do match a0 with | .num f => return .bool f.isNaN | _ => return .bool false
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
  | .str s => return s.map (fun u => .str #[u])  -- code units; surrogate pairs not joined
  | .ref a =>
    let o ← load a
    if isWeak o then typeError "not iterable" else
    if hasHoles o then unsup "iterating an array with holes" else
    match o.kind with
    | .array => return arrayElems o
    | .set es => return es
    | .map es => es.mapM fun (k, x) => newArray #[k, x]
    | _ => typeError "not iterable"
  | _ => typeError "not iterable"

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
  | "thrower", #[v] => throwVal v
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

/-- Call any callable value. -/
def callVal (d : Dispatch) (f this : Val) (args : Array Val) : JS Val := do
  match f with
  | .ref a =>
    match (← load a).kind with
    | .native "thenFinally" #[onFinally] => finallyStep d onFinally (arg args 0) false
    | .native "catchFinally" #[onFinally] => finallyStep d onFinally (arg args 0) true
    | _ => callVal0 d f this args
  | .ext name =>
    if name.startsWith "global:" then
      if let some run := promiseGlobal? (name.drop 7).toString args then return ← run
    callVal0 d f this args
  | _ => callVal0 d f this args

def newClosure (fid : Nat) (captured : Array Val) : JS Val :=
  return .ref (← alloc { kind := .closure fid captured, props := #[] })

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

def getPropD (d : Dispatch) (v : Val) (k : Key) : JS Val :=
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
  | "trimStart" => return .str (s.toList.dropWhile isWs).toArray
  | "trimEnd" => return .str ((s.toList.reverse.dropWhile isWs).reverse).toArray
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
  | "keys" | "values" | "entries" => unsup s!"Array.prototype.{m} iterator"
  | _ => unsup s!"Array.prototype.{m}"

/-! ## Map and Set (iteration results become arrays) -/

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
  | "keys" => newArray (es.map (·.1))
  | "values" => newArray (es.map (·.2))
  | "entries" => do newArray (← es.mapM fun (k, v) => newArray #[k, v])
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
  | "values" | "keys" => newArray es
  | _ => unsup s!"Set.prototype.{m}"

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
      | .map es => mapMethod a o es m args
      | .set es => setMethod a o es m args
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
        | _ => unsup s!"Function.prototype.{m}"
      | _ => if protoNames.contains m then unsup s!"Object.prototype.{m}" else typeError s!"{m} is not a function"
  | .ext n => callVal d (.ext (n ++ "." ++ m)) recv args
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

/-- A global function call: the library's, or the caller's (`Ext`). -/
def globalCall (d : Dispatch) (name : String) (args : Array Val) : JS Val :=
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
  | "Error" | "TypeError" | "RangeError" | "SyntaxError" | "ReferenceError" => newError name (arg args 0)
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
    | .closure .. => unsup "new on a function that is not a class"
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

/-- A module namespace object: each export a getter reading the exporter's cell (live). -/
def newNamespace (entries : Array (String × Val)) : JS Val := do
  let mut hidden := #[]
  for (k, cell) in entries do
    let g ← alloc { kind := .native "nsGet" #[cell], props := #[] }
    hidden := hidden.push (Str.ofString k, Slot.accessor (.ref g) .undef)
  return .ref (← alloc { kind := .plain, props := #[], hidden })

/-- What a module's import slot is bound to in a linked program: module `k`'s slot `s` (its own
cell, or with `s` past its own cells, its namespace cell), or an untranslated value. -/
inductive Bound where
  | cell (k s : Nat)
  | ext (name : String) (canon : String := name)

/-- Create the environments of module `mi` and the modules it requests, transitively, that do
not have one yet: own cells, namespace objects, import slots bound to the exporters' cells
(`Heap.modules`, one entry per module, empty until linked), untranslated imports as `extCell` makes them.
Returns the modules linked now. -/
def linkModules (tdzs : Array (Array Bool)) (imports : Array (Array Bound))
    (namespaces : Array (Array (String × Bound))) (requests : Array (Array Nat)) (mi : Nat)
    (value? : String → Option Val := fun _ => none) : JS (Array Nat) := do
  let n := tdzs.size
  let h ← get
  let mods := if h.modules.size == n then h.modules else Array.replicate n #[]
  -- The modules to link: the request closure of `mi`, minus those linked before.
  let mut seen : Array Bool := Array.replicate n false
  let mut todo := #[mi]
  let mut fresh : Array Nat := #[]
  for _ in [0:n + 1] do
    match todo.back? with
    | none => break
    | some k =>
      todo := todo.pop
      if seen[k]?.getD true then continue
      seen := seen.set! k true
      if (mods[k]?.getD #[]).isEmpty then fresh := fresh.push k
      todo := todo ++ (requests[k]?.getD #[])
  if fresh.isEmpty then return #[]
  let mut owns : Array (Array Val) := Array.replicate n #[]
  let mut nss : Array Val := Array.replicate n .undef
  for k in fresh do
    tick
    owns := owns.set! k (← ownCells (tdzs[k]?.getD #[]))
    nss := nss.set! k (← cellNew .undef)
  let isFresh (k : Nat) : Bool := fresh.contains k
  let bound (b : Bound) : JS Val := match b with
    | .cell k s => do
      if isFresh k then
        let own := owns[k]?.getD #[]
        if h : s < own.size then return own[s] else return nss[k]?.getD .undef
      else
        let m := mods[k]?.getD #[]
        let own := tdzs[k]?.getD #[]
        if s < own.size then return m[s]?.getD .undef else return m.back?.getD .undef
    | .ext name canon => extCell value? name canon
  for k in fresh do
    let es ← ((namespaces[k]?).getD #[]).mapM fun (nm, b) => do return (nm, ← bound b)
    cellSet (nss[k]?.getD .undef) (← newNamespace es)
  let mut mods := mods
  for k in fresh do
    mods := mods.set! k ((owns[k]?.getD #[]) ++ (← ((imports[k]?).getD #[]).mapM bound) ++ #[nss[k]?.getD .undef])
  modify fun h =>
    let st := if h.modState.size == n then h.modState else Array.replicate n 0
    { h with modules := mods, modState := st }
  return fresh

/-- Evaluate module `mi` after the modules it requests, depth first in request order, each once;
a module already being evaluated (a cycle) is skipped, as in ECMA-262 InnerModuleEvaluation. -/
def evaluateModules (requests : Array (Array Nat)) (run : Nat → JS Unit) (mi : Nat) : JS Unit := do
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
      let reqs := requests[m]?.getD #[]
      if h : i < reqs.size then
        stack := stack.set! (stack.size - 1) (m, i + 1)
        let c := reqs[i]
        if (← state c) == 0 then
          setState c 1
          stack := stack.push (c, 0)
      else
        stack := stack.pop
        tick
        run m
        setState m 2

end JsLean
