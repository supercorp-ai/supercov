/-!
# JsLean: JavaScript semantics for code translated by `supercov-lean`

Translated functions are ordinary Lean functions in the `JS` monad. The monad carries the heap,
a call budget (fuel), JavaScript exceptions, and calls into code that was not translated
(imports), which the caller supplies: from recordings, from a model, or from a proof's hypothesis.

Anything this library does not model is `Abrupt.unsup`, never a guess, so a run either agrees
with JavaScript or says it is outside the model.
-/
namespace JsLean

/-- A JavaScript string: UTF-16 code units. -/
abbrev Str := Array UInt16

def Str.ofString (s : String) : Str :=
  s.foldl (fun acc c =>
    let n := c.toNat
    if n < 0x10000 then acc.push n.toUInt16
    else let m := n - 0x10000; (acc.push (0xD800 + m / 1024).toUInt16).push (0xDC00 + m % 1024).toUInt16) #[]

def Str.toString (s : Str) : String := Id.run do
  let mut out := ""
  let mut i := 0
  while h : i < s.size do
    let u := s[i].toNat
    if 0xD800 ≤ u && u < 0xDC00 && i + 1 < s.size then
      let l := s[i+1]!.toNat
      if 0xDC00 ≤ l && l < 0xE000 then
        out := out.push (Char.ofNat (0x10000 + (u - 0xD800) * 1024 + (l - 0xDC00))); i := i + 2; continue
    out := out.push (Char.ofNat u); i := i + 1
  return out

instance : Repr Str := ⟨fun s _ => repr s.toString⟩

/-- Heap address. -/
abbrev Ref := Nat

inductive Val where
  | undef
  | null
  | bool (b : Bool)
  | num (n : Float)
  | str (s : Str)
  | ref (a : Ref)
  /-- A value from code that was not translated (an import), by its name. -/
  | ext (name : String)
  deriving Inhabited, Repr

/-- Property keys. Symbols are not modelled. -/
abbrev Key := Str

/-- What an object is, beyond its properties. -/
inductive Kind where
  | plain
  | array
  | error (name : Str)
  /-- A function: index into the module's function table, and its captured cells. -/
  | closure (fid : Nat) (captured : Array Val)
  /-- A mutable variable shared by closures. -/
  | cell
  | map (entries : Array (Val × Val))
  | set (entries : Array Val)
  /-- A regular expression: its source and flags (`lastIndex` is an own property). -/
  | regex (source : String) (flags : String)
  deriving Inhabited, Repr

structure Obj where
  kind : Kind
  /-- Own properties in insertion order (array elements use their index keys). -/
  props : Array (Key × Val)
  deriving Inhabited, Repr

inductive Abrupt where
  | throw (v : Val)
  | unsup (why : String)
  | fuel
  deriving Inhabited, Repr

structure Heap where
  objs : Array Obj := #[]
  deriving Inhabited

/-- Calls into untranslated code: name, `this`, arguments ↦ result. Supplied by the caller. -/
abbrev Ext := String → Val → Array Val → Heap → Except Abrupt Val × Heap

/-- Exceptions sit above the state, so heap changes made before a `throw` survive a `catch`, as in
JavaScript. -/
abbrev JS := ReaderT Ext (ExceptT Abrupt (StateM Heap))

def unsup {α} (why : String) : JS α := throw (.unsup why)

def alloc (o : Obj) : JS Ref := do
  let h ← get
  set { h with objs := h.objs.push o }
  return h.objs.size

def load (a : Ref) : JS Obj := do
  match (← get).objs[a]? with
  | some o => return o
  | none => unsup "dangling reference"

def store (a : Ref) (o : Obj) : JS Unit :=
  modify fun h => { h with objs := h.objs.set! a o }

/-! ## Cells: variables captured by closures -/

def cellNew (v : Val) : JS Val := return .ref (← alloc { kind := .cell, props := #[(#[], v)] })

def cellGet : Val → JS Val
  | .ref a => do match (← load a).props[0]? with | some (_, v) => return v | none => unsup "cell"
  | _ => unsup "cell"

def cellSet : Val → Val → JS Unit
  | .ref a, v => do let o ← load a; store a { o with props := #[(#[], v)] }
  | _, _ => unsup "cell"

/-! ## Conversions -/

def maxSafe : Float := 9007199254740992.0

/-- `Number::toString` for the values this library prints exactly: integers below 2^53. -/
def numToStr (f : Float) : Except Abrupt Str :=
  if f.isNaN then .ok (Str.ofString "NaN")
  else if f.isInf then .ok (Str.ofString (if f > 0 then "Infinity" else "-Infinity"))
  else if f == 0 then .ok (Str.ofString "0")
  else if f.floor == f && f.abs < maxSafe then
    let n : Int := if f < 0 then -((-f).toUInt64.toNat : Int) else (f.toUInt64.toNat : Int)
    .ok (Str.ofString (toString n))
  else .error (.unsup "Number::toString of a fraction or a large number")

def toStr : Val → JS Str
  | .undef => return Str.ofString "undefined"
  | .null => return Str.ofString "null"
  | .bool b => return Str.ofString (if b then "true" else "false")
  | .num f => match numToStr f with | .ok s => pure s | .error e => throw e
  | .str s => return s
  | .ref _ => unsup "ToString of an object"
  | .ext _ => unsup "ToString of an import"

def isWs (u : UInt16) : Bool :=
  let n := u.toNat
  n == 9 || n == 10 || n == 11 || n == 12 || n == 13 || n == 32 || n == 0xA0 || n == 0x1680 ||
  (0x2000 ≤ n && n ≤ 0x200A) || n == 0x2028 || n == 0x2029 || n == 0x202F || n == 0x205F ||
  n == 0x3000 || n == 0xFEFF

def Str.trim (s : Str) : Str :=
  let l := s.toList.dropWhile isWs
  (l.reverse.dropWhile isWs).reverse.toArray

/-- StringToNumber for decimal integers, `Infinity`, empty; other forms are outside the model. -/
def strToNum (s : Str) : Except Abrupt Float :=
  let t := (Str.trim s).toList.map (·.toNat)
  if t.isEmpty then .ok 0 else
  let (neg, body) := match t with
    | 45 :: r => (true, r) | 43 :: r => (false, r) | r => (false, r)
  if !body.isEmpty && body.all (fun c => 48 ≤ c && c ≤ 57) && body.length ≤ 15 then
    let v := (body.foldl (fun a c => a * 10 + (c - 48)) 0).toFloat
    .ok (if neg then -v else v)
  else if body.all (fun c => (48 ≤ c && c ≤ 57) || c == 46 || c == 101 || c == 69 || c == 120 || c == 88 || c == 111 || c == 98) && !body.isEmpty then
    .error (.unsup "StringToNumber of a non-integer literal")
  else .ok (0.0 / 0.0)

def toNum : Val → JS Float
  | .undef => return 0.0 / 0.0
  | .null => return 0
  | .bool b => return if b then 1 else 0
  | .num f => return f
  | .str s => match strToNum s with | .ok f => pure f | .error e => throw e
  | .ref _ => unsup "ToNumber of an object"
  | .ext _ => unsup "ToNumber of an import"

def truthy : Val → Bool
  | .undef | .null => false
  | .bool b => b
  | .num f => !(f == 0 || f.isNaN)
  | .str s => !s.isEmpty
  | .ref _ | .ext _ => true

def typeOf : Val → JS Val
  | .undef => return .str (Str.ofString "undefined")
  | .null => return .str (Str.ofString "object")
  | .bool _ => return .str (Str.ofString "boolean")
  | .num _ => return .str (Str.ofString "number")
  | .str _ => return .str (Str.ofString "string")
  | .ref a => do match (← load a).kind with
    | .closure .. => return .str (Str.ofString "function")
    | _ => return .str (Str.ofString "object")
  | .ext _ => unsup "typeof an import"

/-! ## Operators -/

def strictEq : Val → Val → JS Bool
  | .undef, .undef | .null, .null => return true
  | .bool a, .bool b => return a == b
  | .num a, .num b => return a == b
  | .str a, .str b => return a == b
  | .ref a, .ref b => return a == b
  | .ext a, .ext b => if a == b then return true else unsup "identity of imports"
  | .ext _, _ | _, .ext _ => unsup "identity of an import"
  | _, _ => return false

/-- `==`, for the cases code uses: `x == null` and same-type comparisons. -/
def looseEq (a b : Val) : JS Bool :=
  match a, b with
  | .undef, .null | .null, .undef | .undef, .undef | .null, .null => return true
  | .undef, _ | .null, _ | _, .undef | _, .null => return false
  | .num _, .num _ | .str _, .str _ | .bool _, .bool _ | .ref _, .ref _ => strictEq a b
  | _, _ => unsup "== across types"

def isPrimStr : Val → Bool | .str _ => true | _ => false

def add (a b : Val) : JS Val := do
  match a, b with
  | .ref _, _ | _, .ref _ => unsup "+ on an object"
  | _, _ =>
  if isPrimStr a || isPrimStr b then return .str ((← toStr a) ++ (← toStr b))
  else return .num ((← toNum a) + (← toNum b))

def arith (op : Float → Float → Float) (a b : Val) : JS Val := do
  return .num (op (← toNum a) (← toNum b))

def jsMod (x y : Float) : Float :=
  if y == 0 || x.isNaN || y.isNaN || x.isInf then 0.0 / 0.0
  else if y.isInf then x
  else x - y * (if x / y < 0 then (x / y).ceil else (x / y).floor)

def lexLt (a b : Str) : Bool := Id.run do
  let n := min a.size b.size
  for i in [0:n] do
    if a[i]! < b[i]! then return true
    if a[i]! > b[i]! then return false
  return a.size < b.size

/-- Abstract relational comparison; `none` is undefined (NaN involved). -/
def lessThan (a b : Val) : JS (Option Bool) := do
  match a, b with
  | .str x, .str y => return some (lexLt x y)
  | _, _ =>
    let x ← toNum a; let y ← toNum b
    if x.isNaN || y.isNaN then return none else return some (x < y)

def lt (a b : Val) : JS Val := return .bool ((← lessThan a b).getD false)
def gt (a b : Val) : JS Val := return .bool ((← lessThan b a).getD false)
def le (a b : Val) : JS Val := return .bool (match (← lessThan b a) with | some r => !r | none => false)
def ge (a b : Val) : JS Val := return .bool (match (← lessThan a b) with | some r => !r | none => false)

/-! ## Objects, arrays, properties -/

def keyOfNat (n : Nat) : Key := Str.ofString (toString n)

def toKey : Val → JS Key
  | .str s => return s
  | .num f => match numToStr f with | .ok s => pure s | .error e => throw e
  | v => toStr v

def protoNames : List String :=
  ["constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString",
   "toString", "valueOf", "__proto__"]

def newObject (props : Array (Key × Val)) : JS Val := return .ref (← alloc { kind := .plain, props })

def newArray (xs : Array Val) : JS Val :=
  return .ref (← alloc { kind := .array, props := xs.mapIdx fun i v => (keyOfNat i, v) })

def arrayElems (o : Obj) : Array Val := o.props.filterMap fun (k, v) =>
  if k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) then some v else none

def strLen (s : Str) : Val := .num s.size.toFloat

def getProp (v : Val) (k : Key) : JS Val := do
  match v with
  | .str s =>
    if k == Str.ofString "length" then return strLen s
    match strToNum k with
    | .ok f => if f.floor == f && f ≥ 0 && f < s.size.toFloat then return .str #[s[f.toUInt64.toNat]!] else unsup "string property"
    | .error _ => unsup s!"string property {k.toString}"
  | .ref a =>
    let o ← load a
    match o.props.find? (·.1 == k) with
    | some (_, x) => return x
    | none =>
      if k == Str.ofString "length" then
        match o.kind with
        | .array => return .num (arrayElems o).size.toFloat
        | _ => pure ()
      if protoNames.contains k.toString then unsup s!"prototype property {k.toString}"
      match o.kind with
      | .plain => return .undef
      | .array => if k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) then return .undef else unsup s!"array property {k.toString}"
      | .error _ => if k == Str.ofString "message" then return .str #[] else unsup s!"error property {k.toString}"
      | _ => unsup s!"property {k.toString} of a built-in object"
  | .undef | .null => throw (.throw (.str (Str.ofString "TypeError")))
  | .ext n => return .ext (n ++ "." ++ k.toString)
  | _ => unsup s!"property {k.toString} of a primitive"

def getV (v k : Val) : JS Val := do getProp v (← toKey k)

def putProp (v : Val) (k : Key) (x : Val) : JS Unit := do
  match v with
  | .ref a =>
    let o ← load a
    if protoNames.contains k.toString then unsup "setting a prototype name"
    match o.props.findIdx? (·.1 == k) with
    | some i => store a { o with props := o.props.set! i (k, x) }
    | none => store a { o with props := o.props.push (k, x) }
  | .undef | .null => throw (.throw (.str (Str.ofString "TypeError")))
  | _ => unsup "setting a property of a primitive"

def putV (v k x : Val) : JS Unit := do putProp v (← toKey k) x

/-! ## Errors and throw -/

def newError (name : String) (msg : Val) : JS Val := do
  let m ← match msg with | .undef => pure #[] | v => toStr v
  return .ref (← alloc { kind := .error (Str.ofString name), props := #[(Str.ofString "message", .str m)] })

def throwVal {α} (v : Val) : JS α := throw (.throw v)

end JsLean
