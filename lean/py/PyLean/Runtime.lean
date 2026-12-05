import PyLean.Arith
/-!
# What generated code calls: globals, imports, functions, classes, exceptions, unpacking
-/
namespace PyLean

/-- The names of Python's `builtins` module that the model implements. -/
def builtinNames : List String :=
  ["len", "isinstance", "issubclass", "type", "bytes", "bytearray", "str", "int", "bool", "float",
   "list", "tuple", "dict", "set", "frozenset", "repr", "iter", "next", "getattr", "hasattr",
   "setattr", "delattr", "min", "max", "sorted", "any", "all", "enumerate", "zip", "range", "sum",
   "abs", "callable", "reversed", "chr", "ord", "format", "divmod", "id", "hash", "print", "object",
   "super", "property", "staticmethod", "classmethod", "NotImplemented", "Ellipsis", "slice",
   "BaseException", "Exception", "TypeError", "ValueError", "KeyError", "IndexError", "LookupError",
   "AttributeError", "NameError", "UnboundLocalError", "AssertionError", "RuntimeError",
   "StopIteration", "ArithmeticError", "ZeroDivisionError", "OverflowError", "NotImplementedError",
   "UnicodeError", "UnicodeEncodeError", "UnicodeDecodeError", "ImportError", "OSError",
   "RecursionError", "GeneratorExit", "KeyboardInterrupt", "SystemExit", "EOFError",
   "BufferError", "MemoryError", "map", "filter", "vars", "globals", "locals", "open", "input",
   "round", "pow", "hex", "oct", "bin", "ascii", "memoryview", "complex"]

/-! ## Modules and globals -/

def moduleRef (m : Nat) : HeapM Ref := do
  match (← get).modules[m]?.join with
  | some r => return r
  | none => unsup s!"module {m} not initialised"

def gGet (m : Nat) (name : String) : HeapM Val := do
  match ← load (← moduleRef m) with
  | .module _ _ gs =>
    match lookupStr gs name with
    | some v => return v
    | none =>
      if builtinNames.contains name then return .bi name
      throwPy "NameError" s!"name '{name}' is not defined"
  | _ => unsup "module"

def gSet (m : Nat) (name : String) (v : Val) : HeapM Unit := do
  let r ← moduleRef m
  match ← load r with
  | .module i n gs => store r (.module i n (setStr gs name v))
  | _ => unsup "module"

def gDel (m : Nat) (name : String) : HeapM Unit := do
  let r ← moduleRef m
  match ← load r with
  | .module i n gs =>
    if (lookupStr gs name).isNone then throwPy "NameError" s!"name '{name}' is not defined"
    store r (.module i n (gs.filter (·.1 != name)))
  | _ => unsup "module"

/-- `import` of package module `i`: run its top-level code the first time (as `sys.modules` does,
a module that is still initialising is returned as it is). -/
def ensureModule (d : Dispatch) (i : Nat) (name : String) : PY Val := do
  let h ← get
  match h.modules[i]?.join with
  | some r => return .ref r
  | none =>
    let mv ← alloc (.module i name #[("__name__", .str name)])
    let r := match mv with | .ref r => r | _ => 0
    modify fun h =>
      let ms := if h.modules.size ≤ i then h.modules ++ Array.replicate (i + 1 - h.modules.size) none else h.modules
      { h with modules := ms.set! i (some r) }
    discard <| d (.init i) #[] #[]
    return mv

/-- `from <module i> import name`. -/
def importFrom (d : Dispatch) (i : Nat) (modName name : String) : PY Val := do
  let mv ← ensureModule d i modName
  match mv with
  | .ref r =>
    match ← load r with
    | .module _ _ gs =>
      match lookupStr gs name with
      | some v => return v
      | none => unsup s!"import of {name} from {modName}: not defined there (a submodule, or an ImportError naming a path)"
    | _ => unsup "module"
  | _ => unsup "module"

/-- `from <module i> import *`: the names in `__all__`, or the public ones. -/
def importStar (d : Dispatch) (i : Nat) (modName : String) : PY (Array (String × Val)) := do
  let mv ← ensureModule d i modName
  match mv with
  | .ref r =>
    match ← load r with
    | .module _ _ gs =>
      match lookupStr gs "__all__" with
      | some all =>
        let names ← iterAll d all
        let mut out := #[]
        for n in names do
          match n with
          | .str s =>
            match lookupStr gs s with
            | some v => out := out.push (s, v)
            | none => throwPy "AttributeError" s!"module '{modName}' has no attribute '{s}'"
          | _ => unsup "__all__ entry"
        return out
      | none => return gs.filter fun (k, _) => !k.startsWith "_"
    | _ => unsup "module"
  | _ => unsup "module"

/-! ## Functions -/

def newFunc (m fid : Nat) (name qualname : String) (cap : Array Val) (defs : Array (Option Val))
    (gen : Bool := false) : HeapM Val :=
  alloc (.func m fid name qualname cap defs gen)

/-- `**globals()` in a call: the module's globals as keyword arguments. -/
def globalsKw (m : Nat) : HeapM (Array (String × Val)) := do
  match ← load (← moduleRef m) with
  | .module _ _ gs => return gs
  | _ => unsup "module"

/-! ## Classes -/

/-- What a base expression contributes to the bases (typing aliases expand like
`__mro_entries__`). -/
def resolveBases (bases : Array Val) : HeapM (Array Val) := do
  let mut out := #[]
  for i in [0:bases.size] do
    let b := bases[i]!
    match b with
    | .bi "typing.Sequence[]" =>
      out := out.push (.bi "collections.abc.Sequence")
      let later := bases.extract (i + 1) bases.size
      if !(later.any fun x => x matches .bi "typing.Generic[]" | .bi "typing.Generic") then
        out := out.push (.bi "typing.Generic")
    | .bi "typing.Generic[]" | .bi "typing.Generic" =>
      if !(out.any (sameClass · (.bi "typing.Generic"))) then out := out.push (.bi "typing.Generic")
    | .bi n =>
      if !isBiClass n then unsup s!"base class {n}"
      if !biBaseOk n then unsup s!"subclassing built-in {n}"
      out := out.push b
    | .ref a =>
      match ← load a with
      | .cls _ => out := out.push b
      | _ => throwPy "TypeError" "bases must be types"
    | .ext n => unsup s!"a base class from untranslated code ({n})"
    | _ => throwPy "TypeError" "bases must be types"
  -- Generic goes last when several aliases add it
  let gen := out.filter (sameClass · (.bi "typing.Generic"))
  let rest := out.filter (!sameClass · (.bi "typing.Generic"))
  return if gen.isEmpty then rest else rest.push (.bi "typing.Generic")

/-- `type.__new__(mcs, name, bases, ns)`: make the class object. -/
def createClass (d : Dispatch) (mcs : Val) (name qualname module : String) (bases : Array Val)
    (ns : Array (String × Val)) (annotations : Array String) : PY Val := do
  let bases := if bases.isEmpty then #[.bi "object"] else bases
  let mut ns := ns
  -- `__new__` is a static method and `__init_subclass__` / `__class_getitem__` class methods,
  -- implicitly.
  for (k, v) in ns do
    if let .ref fa := v then
      if let .func .. ← load fa then
        if k == "__new__" then ns := setStr ns k (← alloc (.staticm v))
        if k == "__init_subclass__" || k == "__class_getitem__" then ns := setStr ns k (← alloc (.classm v))
    if let .ref va := v then
      if let .inst c _ ← load va then
        if (← lookupMro (← mroOf c) "__set_name__").isSome then unsup "__set_name__"
  if (lookupStr ns "__module__").isNone then ns := ns.push ("__module__", .str module)
  if (lookupStr ns "__doc__").isNone then ns := ns.push ("__doc__", .none)
  let qualname := match lookupStr ns "__qualname__" with | some (.str q) => q | _ => qualname
  ns := ns.filter (·.1 != "__qualname__")
  let self ← alloc (.cls { name, qualname, module, bases, mro := #[], ns, metacls := mcs, annotations })
  let mro ← c3 self bases
  match self with
  | .ref a => store a (.cls { name, qualname, module, bases, mro, ns, metacls := mcs, annotations })
  | _ => pure ()
  -- `__init_subclass__` of the parent: only the default ones are modelled.
  match ← lookupMro (mro.extract 1 mro.size) "__init_subclass__" with
  | some (_, .ref _) => unsup "a user-defined __init_subclass__"
  | _ => pure ()
  return self

/-- A `class` statement: choose the metaclass and create the class. -/
def makeClass (d : Dispatch) (name qualname module : String) (bases0 : Array Val)
    (ns : Array (String × Val)) (annotations : Array String) (kw : Array (String × Val)) : PY Val := do
  let bases ← resolveBases bases0
  let explicit := lookupStr kw "metaclass"
  let kw := kw.filter (·.1 != "metaclass")
  if !kw.isEmpty then unsup "class keyword arguments"
  -- The most derived metaclass among the explicit one and the bases' types.
  let mut mcls : Val := explicit.getD (.bi "type")
  for b in bases do
    let mb ← typeOf b
    if ← isSubclass mb mcls then mcls := mb
    else if !(← isSubclass mcls mb) then
      throwPy "TypeError" "metaclass conflict: the metaclass of a derived class must be a (non-strict) subclass of the metaclasses of all its bases"
  match mcls with
  | .bi "type" => createClass d mcls name qualname module bases ns annotations
  | _ =>
    if (← classInfo mcls).isNone then unsup "a metaclass that is not a class"
    let nsDict ← newDict (ns.map fun (k, v) => (.str k, v))
    -- The annotations travel in the namespace as `__annotations__` keys.
    let annDict ← newDict (annotations.map fun k => (.str k, .none))
    dictSet nsDict (.str "__annotations__") annDict
    dictSet nsDict (.str "__qualname__") (.str qualname)
    if (← lookupUser (← mroOf mcls) "__prepare__").isSome then unsup "__prepare__"
    callV d mcls #[.str name, .tuple bases, nsDict]

/-- `type.__new__(mcs, name, bases, dict)` called from Python (a metaclass's `__new__`). -/
def typeNew (d : Dispatch) (mcs : Val) (args : Array Val) (kw : Array (String × Val)) : PY Val := do
  match args with
  | #[.str name, .tuple bases, nsd] =>
    if !kw.isEmpty then unsup "type.__new__ keyword arguments"
    let es ← match nsd with
      | .ref a => do match ← load a with
        | .dict es _ => pure es
        | _ => throwPy "TypeError" "type.__new__() argument 3 must be dict"
      | _ => throwPy "TypeError" "type.__new__() argument 3 must be dict"
    let mut ns := #[]
    let mut ann := #[]
    for (k, v) in es do
      match k with
      | .str "__annotations__" =>
        match v with
        | .ref aa => match ← load aa with
          | .dict ae _ => ann := ae.filterMap fun (k, _) => match k with | .str s => some s | _ => none
          | _ => pure ()
        | _ => pure ()
      | .str s => ns := ns.push (s, v)
      | _ => unsup "non-str class namespace key"
    let module := match lookupStr ns "__module__" with | some (.str m) => m | _ => "?"
    createClass d mcs name name module (← resolveBases bases) ns ann
  | _ => unsup "type.__new__ arguments"

/-- Zero-argument `super()`: `cls` is the class the method was defined in. -/
def superOf (cls obj : Val) : HeapM Val := do
  if cls matches .unbound then throwPy "RuntimeError" "super(): __class__ cell not found"
  alloc (.superObj cls obj)

/-! ## Exceptions -/

/-- The exception a `raise e` statement raises. -/
def mkRaise (d : Dispatch) (v : Val) : PY Val := do
  if ← isClass v then
    if !(← isSubclass v (.bi "BaseException")) then
      throwPy "TypeError" "exceptions must derive from BaseException"
    let e ← callV d v #[]
    if !(← isInst e (.bi "BaseException")) then
      throwPy "TypeError" s!"calling {← reprV d v} should have returned an instance of BaseException, not {← typeName e}"
    return e
  if ← isInst v (.bi "BaseException") then return v
  throwPy "TypeError" "exceptions must derive from BaseException"

/-- `raise e from cause`: the cause must be an exception (or class, or `None`). -/
def raiseCause (d : Dispatch) (cause : Val) : PY Unit := do
  match cause with
  | .none => pure ()
  | c => discard <| mkRaise d c

/-- Whether the exception `e` matches an `except` clause's class (or tuple of classes). -/
def excMatches (d : Dispatch) (e spec : Val) : PY Bool := do
  let one := fun (c : Val) => do
    if !(← isClass c) || !(← isSubclass c (.bi "BaseException")) then
      throwPy "TypeError" "catching classes that do not inherit from BaseException is not allowed"
    isInst e c
  match spec with
  | .tuple cs =>
    for c in cs do if ← one c then return true
    return false
  | c => one c

def assertFail {α} (d : Dispatch) (msg : Option Val) : PY α := do
  match msg with
  | none => throw (.raise (← newExc "AssertionError" #[]))
  | some m => throw (.raise (← newExc "AssertionError" #[m]))

/-! ## Unpacking, call arguments, slices -/

/-- `a, b, c = v`. -/
def unpack (d : Dispatch) (v : Val) (n : Nat) : PY (Array Val) := do
  let fixed : Option (Array Val) ← match v with
    | .tuple xs => pure (some xs)
    | .ref a => do match ← load a with
      | .list xs => pure (some xs)
      | _ => pure none
    | _ => pure none
  match fixed with
  | some xs =>
    if xs.size == n then return xs
    if xs.size < n then throwPy "ValueError" s!"not enough values to unpack (expected {n}, got {xs.size})"
    throwPy "ValueError" s!"too many values to unpack (expected {n})"
  | none =>
    let it ← iterV d v
    let mut out := #[]
    for _ in [0:n] do
      match ← nextV d it with
      | some x => out := out.push x
      | none => throwPy "ValueError" s!"not enough values to unpack (expected {n}, got {out.size})"
    if (← nextV d it).isSome then throwPy "ValueError" s!"too many values to unpack (expected {n})"
    return out

/-- `a, *b, c = v`: `before` and `after` the starred target. -/
def unpackStar (d : Dispatch) (v : Val) (before after : Nat) : PY (Array Val) := do
  let xs ← iterAll d v
  if xs.size < before + after then
    throwPy "ValueError" s!"not enough values to unpack (expected at least {before + after}, got {xs.size})"
  let mid ← newList (xs.extract before (xs.size - after))
  return xs.extract 0 before ++ #[mid] ++ xs.extract (xs.size - after) xs.size

/-- `*v` in a call. -/
def starArgs (d : Dispatch) (v : Val) : PY (Array Val) := iterAll d v

/-- `**v` in a call. -/
def starKw (d : Dispatch) (v : Val) : PY (Array (String × Val)) := do
  match v with
  | .ref a =>
    match ← load a with
    | .dict es _ =>
      let mut out := #[]
      for (k, x) in es do
        match k with
        | .str s => out := out.push (s, x)
        | _ => throwPy "TypeError" "keywords must be strings"
      return out
    | _ => unsup "** of a non-dict mapping"
  | _ => unsup "** of a non-dict mapping"

def newSlice (lo hi st : Val) : HeapM Val := alloc (.slice lo hi st)

/-! ## `with` -/

/-- Enter a context manager: its bound `__exit__` and what `__enter__` returned. -/
def withEnter (d : Dispatch) (cm : Val) : PY (Val × Val) := do
  let t ← typeOf cm
  let mro ← mroOf t
  let some (enter, eo) ← lookupMro mro "__enter__" | throwPy "AttributeError" "__enter__"
  let some (exit, xo) ← lookupMro mro "__exit__" | throwPy "AttributeError" "__exit__"
  let exitB ← bindFound d exit cm xo
  let r ← callV d (← bindFound d enter cm eo) #[]
  return (exitB, r)

/-- Leave: `__exit__(type, value, traceback)`; whether it suppresses the exception. -/
def withExit (d : Dispatch) (exitB : Val) (exc : Option Val) : PY Bool := do
  match exc with
  | none => discard <| callV d exitB #[.none, .none, .none]; return false
  | some e =>
    -- the traceback object is not modelled: an `__exit__` that uses it is outside the model
    let r ← callV d exitB #[← typeOf e, e, .ext "traceback"]
    truthy d r

/-! ## Comprehension and loop helpers -/

def loopBound : Nat := 10000000

/-- A name of a class body: its namespace so far, else what the name means outside. -/
def nsGet (ns : Array (String × Val)) (name : String) (fallback : PY Val) : PY Val :=
  match lookupStr ns name with
  | some v => pure v
  | none => fallback

/-- One `for` clause of a comprehension: `body` per element, results concatenated. -/
def compFlat (d : Dispatch) (src : Val) (body : Val → PY (Array Val)) : PY (Array Val) := do
  let it ← iterV d src
  let mut out := #[]
  for _ in [0:loopBound] do
    match ← nextV d it with
    | some x => out := out ++ (← body x)
    | none => return out
  throw .fuel

/-- `{**m}` in a dict display. -/
def dictMerge (d : Dispatch) (t m : Val) : PY Unit := do
  match m with
  | .ref a =>
    match ← load a with
    | .dict es _ => for (k, v) in es do dictSet t k v
    | _ => unsup "** of a non-dict mapping"
  | _ => throwPy "TypeError" s!"'{← typeName m}' object is not a mapping"

/-- A Python `str` literal from Lean text. -/
def S (s : String) : Val := .str s

end PyLean
