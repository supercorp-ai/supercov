import JsLean.Methods
/-! # The operator and helper names the translator emits -/
namespace JsLean

def sub (a b : Val) : JS Val := do
  if let some r ← bigOp (fun x y => pure (x - y)) a b then return r
  arith (· - ·) a b
def mul (a b : Val) : JS Val := do
  if let some r ← bigOp (fun x y => pure (x * y)) a b then return r
  arith (· * ·) a b
def div (a b : Val) : JS Val := arith (· / ·) a b
def rem (a b : Val) : JS Val := arith jsMod a b
def seq (a b : Val) : JS Val := return .bool (← strictEq a b)
def sne (a b : Val) : JS Val := return .bool !(← strictEq a b)
def leq (a b : Val) : JS Val := return .bool (← looseEq a b)
def lne (a b : Val) : JS Val := return .bool !(← looseEq a b)

def isNullish : Val → Bool
  | .undef | .null => true
  | _ => false

/-- Global names Node defines. -/
def nodeGlobalNames : List String :=
  ["globalThis", "global", "process", "JSON", "Math", "Reflect", "Intl", "Atomics", "console",
   "Object", "Function", "Array", "String", "Number", "Boolean", "Symbol", "BigInt", "Date",
   "RegExp", "Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError",
   "URIError", "AggregateError", "Promise", "Map", "Set", "WeakMap", "WeakSet", "WeakRef",
   "Proxy", "ArrayBuffer", "SharedArrayBuffer", "DataView", "Uint8Array", "Int8Array",
   "Uint16Array", "Int16Array", "Uint32Array", "Int32Array", "Float32Array", "Float64Array",
   "BigInt64Array", "BigUint64Array", "Uint8ClampedArray", "Buffer", "URL", "URLSearchParams",
   "TextEncoder", "TextDecoder", "AbortController", "AbortSignal", "Headers", "Request",
   "Response", "fetch", "FormData", "Blob", "File", "WebSocket", "setTimeout",
   "clearTimeout", "setInterval", "clearInterval", "setImmediate", "clearImmediate",
   "queueMicrotask", "structuredClone", "parseInt", "parseFloat", "isNaN", "isFinite",
   "encodeURIComponent", "decodeURIComponent", "encodeURI", "decodeURI", "EventTarget", "Event",
   "CustomEvent", "DOMException", "crypto", "performance", "navigator", "atob", "btoa",
   "MessageChannel", "MessagePort", "BroadcastChannel", "ReadableStream", "WritableStream",
   "TransformStream", "CompressionStream", "DecompressionStream"]

/-- Global names of browsers and other runtimes, which Node does not define. -/
def absentGlobalNames : List String :=
  ["window", "document", "self", "location", "Deno", "Bun", "importScripts",
   "WorkerGlobalScope", "XMLHttpRequest", "localStorage", "sessionStorage"]

/-- `k in o` for own properties of plain objects, arrays and functions. -/
def hasIn (k o : Val) : JS Val := do
  match o with
  | .ref a =>
    let ob ← load a
    let key ← toKey k
    if (← lookupSlot a key).isSome then return .bool true
    if protoNames.contains key.toString then unsup "`in` on a prototype name"
    match ob.kind with
    | .plain | .array => return .bool false
    -- A function's own `name` and `length`, and Function.prototype's methods; a class's own
    -- `prototype` (a function's depends on how it was written).
    | .closure .. | .classCtor .. =>
      let k := key.toString
      if k == "name" || k == "length" || k == "call" || k == "apply" || k == "bind" then
        return .bool true
      if k == "prototype" then
        match ob.kind with
        | .classCtor .. => return .bool true
        | _ => unsup "`prototype` in a function"
      return .bool false
    -- An error: past its own properties and its classes' members, `name` and `message` of
    -- Error.prototype and V8's own `stack`.
    | .error _ =>
      let k := key.toString
      return .bool (k == "name" || k == "message" || k == "stack")
    | _ => unsup "`in` on a built-in object"
  -- `name in globalThis`: Node's globals and those the shims define are there; a browser's or
  -- another runtime's (`document`, `Deno`) are not. Others are outside the model.
  | .ext "global:globalThis" => do
    let key := (← toKey k).toString
    if (← get).globals.any (·.1 == key) || nodeGlobalNames.contains key then return .bool true
    if absentGlobalNames.contains key then return .bool false
    unsup s!"`{key}` in globalThis"
  | .ext _ => unsup "`in` on an import"
  | _ => typeError "`in` on a primitive"

/-- Whether `proto` is on the prototype chain of `x` (OrdinaryHasInstance after the
`prototype` read). -/
def protoChainHas (x : Val) (proto : Ref) : JS Bool := do
  match x with
  | .ref a =>
    let mut cur := (← load a).proto
    for _ in [0:(← get).count + 1] do
      match cur with
      | none => return false
      | some p =>
        if p == proto then return true
        cur := (← load p).proto
    return false
  | _ => return false

/-- `x instanceof C` for translated classes and the built-in error and collection constructors. -/
def instanceOf (x c : Val) : JS Val := do
  match c with
  | .ext name =>
    match x with
    | .ref a =>
      let o ← load a
      match name, o.kind with
      | "global:Error", .error _ => return .bool true
      | "global:Error", _ => return .bool false
      | "global:TypeError", .error n | "global:RangeError", .error n
      | "global:SyntaxError", .error n | "global:ReferenceError", .error n =>
        return .bool (n.toString == (name.drop 7).toString)
      | "global:TypeError", _ | "global:RangeError", _ | "global:SyntaxError", _
      | "global:ReferenceError", _ => return .bool false
      | "global:Map", .map _ | "global:WeakMap", .map _ => return .bool (isWeak o == (name == "global:WeakMap"))
      | "global:Set", .set _ | "global:WeakSet", .set _ => return .bool (isWeak o == (name == "global:WeakSet"))
      | "global:WeakMap", _ | "global:WeakSet", _ => return .bool false
      | "global:Array", .array => return .bool true
      | "global:Map", _ | "global:Set", _ | "global:Array", _ => return .bool false
      | "global:RegExp", k => return .bool (k matches .regex ..)
      | "global:Promise", k => return .bool (k matches .promise ..)
      | "global:Object", _ => return .bool true
      -- No object is a primitive wrapper: `new String(…)` and `extends String` are refused.
      | "global:String", _ | "global:Number", _ | "global:Boolean", _ => return .bool false
      | "global:Function", k => return .bool (k matches .closure .. | .classCtor .. | .native ..)
      -- A platform object (`host:Buffer`) is an instance of its class (`global:Buffer`).
      | n, .native h _ =>
        if h.startsWith "host:" && n.startsWith "global:" then
          return .bool ((h.drop 5).toString == (n.drop 7).toString ||
            ((h.drop 5).toString == "Buffer" && (n.drop 7).toString == "Uint8Array"))
        else unsup s!"instanceof {name}"
      | n, _ =>
        if n.startsWith "global:" && ["Buffer", "Uint8Array", "URL", "URLSearchParams"].contains (n.drop 7).toString
        then return .bool false else unsup s!"instanceof {name}"
    | _ => return .bool false
  | .ref c' =>
    match (← load c').kind with
    | .classCtor .. =>
      match ← getProp c (Str.ofString "prototype") with
      | .ref p => return .bool (← protoChainHas x p)
      | _ => typeError "prototype is not an object"
    | _ => unsup "instanceof a translated function"
  | _ => typeError "Right-hand side of 'instanceof' is not callable"

/-- A bigint literal: an opaque value holding its digits. Arithmetic on it, or any conversion,
is outside the model; holding it (a module-level constant) is not. -/
def bigintLit (digits : String) : JS Val :=
  return .ref (← alloc { kind := .native "host:BigInt" #[.str (Str.ofString digits)], props := #[] })

/-- Own enumerable properties of `src` (at `v`) with their values, in insertion order
(CopyDataProperties): an enumerable accessor's getter is called, in its place. -/
def ownEnumValues (get : Val → Key → JS Val) (v : Val) (src : Obj) (what : String) :
    JS (Array (Key × Val)) := do
  if !src.enumAccessors then return src.props
  -- Index keys go first in the key order; with accessors among them that order is not kept.
  if src.enumAt.any (isIndexKey ·.1) || src.props.any (isIndexKey ·.1) then
    unsup s!"{what} of an object with an accessor and index keys"
  let mut out := #[]
  for (k, x) in src.enumKeys do
    match x with
    | some x => out := out.push (k, x)
    | none => out := out.push (k, ← get v k)
  return out

/-- `{ ...v }` into `o`: own enumerable properties, in order; `get` reads an accessor. -/
def spreadInto (get : Val → Key → JS Val) (o v : Val) : JS Unit := do
  match v with
  | .undef | .null => pure ()
  | .ref a =>
    let src ← load a
    match src.kind with
    | .plain | .array => for (k, x) in ← ownEnumValues get v src "spread" do putProp o k x
    | _ => unsup "spread of a built-in object"
  -- a string's code units, under their indices
  | .str s => for h : i in [0:s.size] do putProp o (keyOfNat i) (.str #[s[i]])
  | _ => pure ()

/-- `typeof name` for a name nothing declares. -/
def typeOfGlobal (name : String) : JS Val :=
  if name == "undefined" then return .str (Str.ofString "undefined") else unsup s!"typeof global {name}"

/-- Keys `for … in` visits: own properties of a plain object or array. -/
def forInKeys (v : Val) : JS (Array Val) := do
  match v with
  | .ref a =>
    let o ← load a
    if o.enumAccessors then unsup "for-in over an object with an accessor"
    if o.proto.isSome then unsup "for-in over an object with a prototype chain"
    match o.kind with
    | .plain | .array => return o.props.map (.str ·.1)
    | _ => unsup "for-in over a built-in object"
  | .undef | .null => return #[]
  | _ => unsup "for-in over a primitive"

/-! ## Bitwise and exponent operators (ECMA-262 §7.1.6, §13.12, §6.1.6.1) -/

/-- ToInt32 as an integer in [-2^31, 2^31). -/
def toInt32 (v : Val) : JS Int := do
  let x ← toNum v
  if x.isNaN || x.isInf then return 0
  let t := if x < 0 then x.ceilK else x.floorK
  if t.abs ≥ 9223372036854775808.0 then unsup "ToInt32 of a number at or past 2^63"
  let i : Int := if t < 0 then -((-t).toUInt64.toNat : Int) else (t.toUInt64.toNat : Int)
  let m := i % 4294967296
  return if m ≥ 2147483648 then m - 4294967296 else m

/-- ToUint32 (as `JsLean.toUint32` of the regex library), from ToInt32. -/
def toUint32Of (v : Val) : JS Nat := do
  let i ← toInt32 v
  return (if i < 0 then i + 4294967296 else i).toNat

def ofInt32 (n : Int) : Val := .num (Float.ofInt n)

def signed32 (u : UInt32) : Int :=
  let n := u.toNat
  if n ≥ 2147483648 then (n : Int) - 4294967296 else n

def bitAnd (a b : Val) : JS Val := do
  return ofInt32 (signed32 ((← toUint32Of a).toUInt32 &&& (← toUint32Of b).toUInt32))
def bitOr (a b : Val) : JS Val := do
  return ofInt32 (signed32 ((← toUint32Of a).toUInt32 ||| (← toUint32Of b).toUInt32))
def bitXor (a b : Val) : JS Val := do
  return ofInt32 (signed32 ((← toUint32Of a).toUInt32 ^^^ (← toUint32Of b).toUInt32))
/-- Unary `-`: a bigint's negation, else the number's. -/
def negate (a : Val) : JS Val := do
  if let some i ← bigOf? a then return ← newBig (-i)
  return .num (-(← toNum a))

def bitNot (a : Val) : JS Val := do
  return ofInt32 (signed32 (~~~ (← toUint32Of a).toUInt32))
/-- `<<`: the count is taken modulo 32. -/
def shl (a b : Val) : JS Val := do
  let s := (← toUint32Of b) % 32
  return ofInt32 (signed32 ((← toUint32Of a).toUInt32 <<< s.toUInt32))
/-- `>>`: arithmetic shift (floor division by 2^s). -/
def sar (a b : Val) : JS Val := do
  let s := (← toUint32Of b) % 32
  return ofInt32 (Int.ediv (← toInt32 a) ((2 : Int) ^ s))
/-- `>>>`: logical shift, an unsigned result. -/
def shr (a b : Val) : JS Val := do
  let s := (← toUint32Of b) % 32
  return .num ((← toUint32Of a) / 2 ^ s).toFloat

/-- `**` (Number::exponentiate): C `pow`, except that ±1 to an infinite power is NaN. -/
def expo (a b : Val) : JS Val := do
  let x ← toNum a
  let y ← toNum b
  if y.isNaN then return .num (0.0 / 0.0)
  if x.abs == 1 && y.isInf then return .num (0.0 / 0.0)
  return .num (Float.pow x y)

/-! ## `delete`, object rest, object literal accessors -/

/-- `delete o[k]`: removes an own configurable property (class members and array elements are
outside the model). -/
def deleteProp (o k : Val) : JS Val := do
  match o with
  | .ref a =>
    let key ← toKey k
    let ob ← load a
    if ob.kind matches .array then
      if key.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) then unsup "delete of an array element"
      if key == Str.ofString "length" then throwTypeError "Cannot delete property 'length' of [object Array]"
    if ob.fixed.contains key then throwTypeError s!"Cannot delete property '{key.toString}' of object"
    if ob.hidden.any (·.1 == key) then
      -- non-configurable: a class's `prototype`
      if ob.kind matches .classCtor .. && key == Str.ofString "prototype" then
        throwTypeError s!"Cannot delete property '{key.toString}' of object"
      -- an async generator's methods (in Node on its prototype) and internal markers
      if ob.hidden.any (·.1 == Str.ofString "@@Symbol.asyncIterator") || key == weakKey then
        unsup "delete of a built-in hidden property"
      store a { ob with hidden := ob.hidden.filter (·.1 != key) }
      return .bool true
    store a (ob.dropProp key)
    return .bool true
  | .undef | .null => typeError "Cannot convert undefined or null to object"
  | _ => return .bool true

/-- `{ a, ...rest } = v`: rest gets the own enumerable properties not named before
(CopyDataProperties). -/
def objectRest (get : Val → Key → JS Val) (v : Val) (excluded : Array Key) : JS Val := do
  match v with
  | .undef | .null => typeError "Cannot destructure undefined or null"
  | .ref a =>
    let o ← load a
    match o.kind with
    | .plain | .array => newObject ((← ownEnumValues get v o "object rest").filter fun (k, _) => !excluded.contains k)
    | _ => unsup "object rest of a built-in object"
  | .str _ => unsup "object rest of a string"
  | _ => newObject #[]

/-- `get k() {}` / `set k(v) {}` in an object literal: an enumerable accessor (in the place of a
data property it replaces, else last). -/
def defineLiteralAccessor (obj key g s : Val) (enumerable : Bool := true) : JS Unit := do
  let k ← toKey key
  match obj with
  | .ref a =>
    let o ← load a
    let prev := o.hidden.find? (·.1 == k)
    let (g0, s0) := match prev with
      | some (_, .accessor g0 s0) => (g0, s0)
      | _ => (Val.undef, Val.undef)
    let slot := Slot.accessor (if g matches .undef then g0 else g) (if s matches .undef then s0 else s)
    -- Its place: kept if it is already an enumerable accessor, else that of the data property it
    -- replaces, else after every own key so far.
    let place := if !enumerable then none else match o.enumAt.find? (·.1 == k) with
      | some (_, p) => some p
      | none => some ((o.props.findIdx? (·.1 == k)).getD o.props.size)
    let o := o.dropProp k
    let enumAt := o.enumAt.filter (·.1 != k)
    let enumAt := match place with
      | some p => enumAt.push (k, p)
      | none => enumAt
    let hidden := match o.hidden.findIdx? (·.1 == k) with
      | some i => o.hidden.set! i (k, slot)
      | none => o.hidden.push (k, slot)
    store a { o with hidden, enumAt, enumAccessors := !enumAt.isEmpty }
  | _ => unsup "accessor on a primitive"

end JsLean
