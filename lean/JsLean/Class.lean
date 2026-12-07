import JsLean.Ops
/-!
# Classes (ECMA-262 §15.7)

A class is a `Kind.classCtor` object: its `[[Construct]]` is a translated function called with
`this` = new.target, which allocates the instance (base class) or gets it from `super(...)`
(derived class), runs the instance field initialiser, then the constructor body. Methods,
accessors, `prototype` and `constructor` are non-enumerable (`Obj.hidden`). Private names are keyed
by the class constructor that declares them, so each evaluation of a class has its own.
-/
namespace JsLean

def keyOf (k : Val) : JS Key := toKey k

/-- ClassDefinitionEvaluation's objects: the prototype (inheriting from the parent's) and the
constructor `F` (inheriting from the parent constructor). `parent` is `undef` without `extends`. -/
def classDefine (fid : Nat) (cap : Array Val) (hasParent : Bool) (parent fields : Val) : JS Val := do
  let (protoParent, ctorParent) ← if !hasParent then pure (none, none) else
    match parent with
    | .null => pure (none, none)
    | .ref a => do
      match (← load a).kind with
      | .classCtor .. =>
        match ← getProp parent (Str.ofString "prototype") with
        | .ref pp => pure (some pp, some a)
        | .null => pure (none, some a)
        | _ => typeError "Class extends value does not have valid prototype property"
      | .closure .. => unsup "a class extending a function that is not a class"
      | _ => typeError "Class extends value is not a constructor or null"
    | .ext _ => pure (none, none)
    | _ => typeError "Class extends value is not a constructor or null"
  let proto ← alloc { kind := .plain, props := #[], proto := protoParent }
  let f ← alloc { kind := .classCtor fid cap (if hasParent then parent else .undef) fields, props := #[],
                  proto := ctorParent, hidden := #[(Str.ofString "prototype", .data (.ref proto))] }
  let po ← load proto
  store proto { po with hidden := po.hidden.push (Str.ofString "constructor", .data (.ref f)) }
  return .ref f

/-- The class's `prototype` object. -/
def classProto (f : Val) : JS Val := getProp f (Str.ofString "prototype")

def setHidden (target : Val) (k : Key) (s : Slot) : JS Unit := do
  match target with
  | .ref a =>
    let o ← load a
    -- a non-enumerable member: no longer an own enumerable key
    let o := o.dropProp k
    let enumAt := o.enumAt.filter (·.1 != k)
    let o := { o with enumAt, enumAccessors := !enumAt.isEmpty }
    match o.hidden.findIdx? (·.1 == k) with
    | some i => store a { o with hidden := o.hidden.set! i (k, s) }
    | none => store a { o with hidden := o.hidden.push (k, s) }
  | _ => unsup "defining a member on a primitive"

/-- A method (non-enumerable data property) on the prototype or, for `static`, the class. -/
def defineMethod (target key f : Val) : JS Unit := do setHidden target (← keyOf key) (.data f)

/-- `get`/`set` members: one accessor slot per key, merging the two halves. -/
def defineAccessor (target key g s : Val) : JS Unit := do
  let k ← keyOf key
  let prev ← match target with
    | .ref a => do pure ((← load a).hidden.find? (·.1 == k))
    | _ => pure none
  let (g0, s0) := match prev with
    | some (_, .accessor g0 s0) => (g0, s0)
    | _ => (Val.undef, Val.undef)
  setHidden target k (.accessor (if g matches .undef then g0 else g) (if s matches .undef then s0 else s))

/-- A public field: CreateDataPropertyOrThrow on the instance (or the class for `static`). -/
def defineField (obj key v : Val) : JS Unit := do
  let k ← keyOf key
  match obj with
  | .ref a =>
    let o ← load a
    let o := { o with hidden := o.hidden.filter (·.1 != k) }
    match o.props.findIdx? (·.1 == k) with
    | some i => store a { o with props := o.props.set! i (k, v) }
    | none => store a { o with props := o.props.push (k, v) }
  | _ => unsup "a field on a primitive"

/-- A base class's instance: an ordinary object inheriting from new.target's `prototype`. -/
def allocThis (nt : Val) : JS Val := do
  let proto ← match ← getProp nt (Str.ofString "prototype") with
    | .ref p => pure (some p)
    | _ => pure none
  return .ref (← alloc { kind := .plain, props := #[], proto })

/-- Run the instance field initialiser of class `home` on `this`. -/
def runFields (d : Dispatch) (home this : Val) : JS Unit := do
  match home with
  | .ref a =>
    match (← load a).kind with
    | .classCtor _ _ _ fields => if !(fields matches .undef) then discard (callVal d fields this #[])
    | _ => unsup "fields of a non-class"
  | _ => unsup "fields of a non-class"

/-- `super(...args)` in the constructor of class `home`, constructing for new.target `nt`; `cur`
is `this` so far (`undef` until initialised). Returns the initialised `this`. -/
def superCall (d : Dispatch) (home nt cur : Val) (args : Array Val) : JS Val := do
  if !(cur matches .undef) then
    throwVal (← newError "ReferenceError" (.str (Str.ofString "Super constructor may only be called once")))
  let parent ← match home with
    | .ref a => do match (← load a).kind with
      | .classCtor _ _ p _ => pure p
      | _ => unsup "super in a non-class"
    | _ => unsup "super in a non-class"
  let this ← match parent with
    | .ref p => do
      match (← load p).kind with
      | .classCtor pfid pcap _ _ => d pfid nt pcap args
      | _ => typeError "Super constructor is not a constructor"
    | .ext name =>
      match name with
      | "global:Error" | "global:TypeError" | "global:RangeError" | "global:SyntaxError" | "global:ReferenceError" => do
        let e ← newError (name.drop 7).toString (arg args 0)
        -- InstallErrorCause: an options object with an own `cause`
        if let .ref o := arg args 1 then
          if (← load o).props.any (·.1 == Str.ofString "cause") then
            putProp e (Str.ofString "cause") (← getProp (.ref o) (Str.ofString "cause"))
        match e, ← getProp nt (Str.ofString "prototype") with
        | .ref ea, .ref p => do let o ← load ea; store ea { o with proto := some p }
        | _, _ => pure ()
        pure e
      | _ => unsup s!"a class extending {name}"
    | _ => typeError "Super constructor null of anonymous class is not a constructor"
  runFields d home this
  return this

/-- `this` in a derived constructor: a ReferenceError before `super(...)`. -/
def checkThis (this : Val) : JS Val := do
  if this matches .undef then
    throwVal (← newError "ReferenceError" (.str (Str.ofString "Must call super constructor before accessing 'this'")))
  return this

/-- The value `new` returns: an object the constructor returned, else `this`. -/
def ctorResult (derived : Bool) (r this : Val) : JS Val := do
  match r with
  | .ref _ => return r
  | .undef => if derived then checkThis this else return this
  | _ => if derived then typeError "Derived constructors may only return object or undefined" else return this

/-- Where `super.x` starts looking: the parent prototype (instance members) or the parent class
(static members). -/
def superBase (home : Val) (isStatic : Bool) : JS (Option Ref ⊕ String) := do
  match home with
  | .ref a =>
    let o ← load a
    let parentExt := match o.kind with | .classCtor _ _ (.ext n) _ => some n | _ => none
    let start ← if isStatic then pure o.proto else do
      match ← getProp home (Str.ofString "prototype") with
      | .ref p => pure (← load p).proto
      | _ => pure none
    match start, parentExt with
    | none, some n => return .inr (if isStatic then n else n ++ ".prototype")
    | s, _ => return .inl s
  | _ => unsup "super outside a class"

/-- `super.key` read with receiver `this`. -/
def superGet (d : Dispatch) (home : Val) (isStatic : Bool) (key this : Val) : JS Val := do
  let k ← keyOf key
  match ← superBase home isStatic with
  | .inr n => if isStatic then return .ext (n ++ "." ++ k.toString) else unsup s!"super.{k.toString} on a built-in prototype"
  | .inl none => if protoNames.contains k.toString then unsup s!"super.{k.toString}" else return .undef
  | .inl (some p) =>
    match ← lookupSlot p k with
    | some (.data v) => return v
    | some (.accessor g _) => if g matches .undef then return .undef else callVal d g this #[]
    | none => if protoNames.contains k.toString then unsup s!"super.{k.toString}" else return .undef

/-! ## Private names -/

def homeRef (home : Val) : JS Ref := do
  match home with
  | .ref h => return h
  | _ => unsup "private name outside a class"

def privGet (obj home : Val) (name : String) : JS Val := do
  let h ← homeRef home
  let k := Str.ofString name
  match obj with
  | .ref a =>
    match (← load a).privs.find? (fun (c, k', _) => c == h && k' == k) with
    | some (_, _, v) => return v
    | none => typeError s!"Cannot read private member {name} from an object whose class did not declare it"
  | _ => typeError s!"Cannot read private member {name} from a primitive"

def privSet (obj home : Val) (name : String) (v : Val) : JS Unit := do
  let h ← homeRef home
  let k := Str.ofString name
  match obj with
  | .ref a =>
    let o ← load a
    match o.privs.findIdx? (fun (c, k', _) => c == h && k' == k) with
    | some i => store a { o with privs := o.privs.set! i (h, k, v) }
    | none => typeError s!"Cannot write private member {name} to an object whose class did not declare it"
  | _ => typeError s!"Cannot write private member {name} to a primitive"

/-- PrivateFieldAdd / PrivateMethodOrAccessorAdd. -/
def privDefine (obj home : Val) (name : String) (v : Val) : JS Unit := do
  let h ← homeRef home
  let k := Str.ofString name
  match obj with
  | .ref a =>
    let o ← load a
    if o.privs.any (fun (c, k', _) => c == h && k' == k) then
      typeError s!"Cannot initialize {name} twice on the same object"
    store a { o with privs := o.privs.push (h, k, v) }
  | _ => unsup "private member on a primitive"

/-- `#name in obj`. -/
def privHas (obj home : Val) (name : String) : JS Val := do
  let h ← homeRef home
  let k := Str.ofString name
  match obj with
  | .ref a => return .bool ((← load a).privs.any (fun (c, k', _) => c == h && k' == k))
  | _ => typeError "Cannot use 'in' operator to search for a private field in a primitive"

/-- A class member as a value: `part` 0 the method, 1 the getter, 2 the setter, on the prototype
or (`isStatic`) the class. -/
def classMember (cls : Val) (isStatic : Bool) (key : String) (part : Nat) : JS Val := do
  let target ← if isStatic then pure cls else classProto cls
  match target with
  | .ref a =>
    match (← load a).hidden.find? (·.1 == Str.ofString key), part with
    | some (_, .data f), 0 => return f
    | some (_, .accessor g _), 1 => return g
    | some (_, .accessor _ st), 2 => return st
    | _, _ => unsup s!"no class member {key}"
  | _ => unsup "not a class"

end JsLean
