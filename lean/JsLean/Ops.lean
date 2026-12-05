import JsLean.Methods
/-! # The operator and helper names the translator emits -/
namespace JsLean

def sub (a b : Val) : JS Val := arith (· - ·) a b
def mul (a b : Val) : JS Val := arith (· * ·) a b
def div (a b : Val) : JS Val := arith (· / ·) a b
def rem (a b : Val) : JS Val := arith jsMod a b
def seq (a b : Val) : JS Val := return .bool (← strictEq a b)
def sne (a b : Val) : JS Val := return .bool !(← strictEq a b)
def leq (a b : Val) : JS Val := return .bool (← looseEq a b)
def lne (a b : Val) : JS Val := return .bool !(← looseEq a b)

def isNullish : Val → Bool
  | .undef | .null => true
  | _ => false

/-- `k in o` for own properties of plain objects and arrays. -/
def hasIn (k o : Val) : JS Val := do
  match o with
  | .ref a =>
    let ob ← load a
    let key ← toKey k
    if (← lookupSlot a key).isSome then return .bool true
    if protoNames.contains key.toString then unsup "`in` on a prototype name"
    match ob.kind with
    | .plain | .array => return .bool false
    | _ => unsup "`in` on a built-in object"
  | _ => typeError "`in` on a primitive"

/-- Whether `proto` is on the prototype chain of `x` (OrdinaryHasInstance after the
`prototype` read). -/
def protoChainHas (x : Val) (proto : Ref) : JS Bool := do
  match x with
  | .ref a =>
    let mut cur := (← load a).proto
    for _ in [0:(← get).objs.size + 1] do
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
      | "global:Map", .map _ => return .bool true
      | "global:Set", .set _ => return .bool true
      | "global:Array", .array => return .bool true
      | "global:Map", _ | "global:Set", _ | "global:Array", _ => return .bool false
      | _, _ => unsup s!"instanceof {name}"
    | _ => return .bool false
  | .ref c' =>
    match (← load c').kind with
    | .classCtor .. =>
      match ← getProp c (Str.ofString "prototype") with
      | .ref p => return .bool (← protoChainHas x p)
      | _ => typeError "prototype is not an object"
    | _ => unsup "instanceof a translated function"
  | _ => typeError "Right-hand side of 'instanceof' is not callable"

/-- `{ ...v }` into `o`: own enumerable properties, in order. -/
def spreadInto (o v : Val) : JS Unit := do
  match v with
  | .undef | .null => pure ()
  | .ref a =>
    let src ← load a
    match src.kind with
    | .plain | .array => for (k, x) in src.props do putProp o k x
    | _ => unsup "spread of a built-in object"
  | .str _ => unsup "spread of a string into an object"
  | _ => pure ()

/-- `typeof name` for a name nothing declares. -/
def typeOfGlobal (name : String) : JS Val :=
  if name == "undefined" then return .str (Str.ofString "undefined") else unsup s!"typeof global {name}"

/-- Keys `for … in` visits: own properties of a plain object or array. -/
def forInKeys (v : Val) : JS (Array Val) := do
  match v with
  | .ref a =>
    let o ← load a
    match o.kind with
    | .plain | .array => return o.props.map (.str ·.1)
    | _ => unsup "for-in over a built-in object"
  | .undef | .null => return #[]
  | _ => unsup "for-in over a primitive"

end JsLean
