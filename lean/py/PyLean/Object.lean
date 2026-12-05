import PyLean.Text
/-!
# The object model: types, MRO, calls, attributes

Everything that can run Python code takes the package `Dispatch` (`d`), which has one unit of
fuel less than its caller, so these definitions need no recursion of their own.
-/
namespace PyLean

/-! ## Built-in classes -/

/-- The MRO of the built-in classes of the model, by name (`none`: not a built-in class). -/
def biMro (n : String) : Option (List String) :=
  let exc := fun (xs : List String) => xs ++ ["Exception", "BaseException", "object"]
  match n with
  | "object" => some ["object"]
  | "type" | "int" | "float" | "str" | "bytes" | "bytearray" | "list" | "tuple" | "dict" | "set"
  | "frozenset" | "NoneType" | "function" | "method" | "module" | "range" | "slice" | "property"
  | "staticmethod" | "classmethod" | "super" | "generator" | "builtin_function_or_method"
  | "NotImplementedType" | "iterator" | "ellipsis" => some [n, "object"]
  | "bool" => some ["bool", "int", "object"]
  | "BaseException" => some ["BaseException", "object"]
  | "GeneratorExit" | "KeyboardInterrupt" | "SystemExit" => some [n, "BaseException", "object"]
  | "Exception" => some (exc [])
  | "TypeError" | "ValueError" | "LookupError" | "AttributeError" | "NameError" | "AssertionError"
  | "RuntimeError" | "StopIteration" | "ArithmeticError" | "ImportError" | "OSError"
  | "EOFError" | "BufferError" | "MemoryError" => some (exc [n])
  | "KeyError" | "IndexError" => some (exc [n, "LookupError"])
  | "UnicodeError" => some (exc [n, "ValueError"])
  | "UnicodeEncodeError" | "UnicodeDecodeError" => some (exc [n, "UnicodeError", "ValueError"])
  | "NotImplementedError" | "RecursionError" => some (exc [n, "RuntimeError"])
  | "UnboundLocalError" => some (exc [n, "NameError"])
  | "ZeroDivisionError" | "OverflowError" => some (exc [n, "ArithmeticError"])
  | "dataclasses.FrozenInstanceError" => some (exc [n, "AttributeError"])
  | "abc.ABC" | "typing.Generic" => some [n, "object"]
  | "collections.abc.Sequence" =>
    some [n, "collections.abc.Reversible", "collections.abc.Collection", "collections.abc.Sized",
      "collections.abc.Iterable", "collections.abc.Container", "object"]
  | "collections.abc.Reversible" =>
    some [n, "collections.abc.Iterable", "object"]
  | "collections.abc.Collection" =>
    some [n, "collections.abc.Sized", "collections.abc.Iterable", "collections.abc.Container", "object"]
  | "collections.abc.Sized" | "collections.abc.Iterable" | "collections.abc.Container" => some [n, "object"]
  | _ => none

def isBiClass (n : String) : Bool := (biMro n).isSome

/-- A class's `__name__`. -/
def biShortName (n : String) : String := (n.splitOn ".").getLast!

/-- Built-in classes whose instances have a `__dict__` (those that are not slotted). -/
def biHasDict (n : String) : Bool :=
  match biMro n with
  | some l => l.contains "BaseException"
  | none => false

/-- Built-in classes this model allows as bases of translated classes. -/
def biBaseOk (n : String) : Bool :=
  n == "object" || n == "type" || n == "abc.ABC" || n == "typing.Generic" ||
  n.startsWith "collections.abc." || (biMro n |>.map (·.contains "BaseException") |>.getD false)

/-- Whether `n` is one of the exception classes whose own namespace holds only `__init__`,
`__new__` and `__doc__` (CPython's `SimpleExtendsException`). -/
def simpleExc (n : String) : Bool :=
  ["Exception", "TypeError", "ValueError", "LookupError", "IndexError", "AssertionError",
   "RuntimeError", "ArithmeticError", "ZeroDivisionError", "OverflowError", "NotImplementedError",
   "RecursionError", "UnboundLocalError", "UnicodeError", "GeneratorExit", "KeyboardInterrupt",
   "EOFError", "BufferError", "MemoryError", "dataclasses.FrozenInstanceError"].contains n

/-- The names in a built-in class's own namespace (`none`: not listed, so any lookup reaching it
is outside the model). -/
def biOwnNames (n : String) : Option (List String) :=
  let abcMeta := ["__slots__", "__doc__", "__module__", "__abstractmethods__", "_abc_impl"]
  match n with
  | "object" => some ["__class__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__",
      "__ge__", "__getattribute__", "__gt__", "__hash__", "__init__", "__init_subclass__",
      "__le__", "__lt__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__",
      "__setattr__", "__sizeof__", "__str__", "__subclasshook__"]
  | "BaseException" => some ["__repr__", "__str__", "__getattribute__", "__setattr__",
      "__delattr__", "__init__", "__new__", "__reduce__", "__setstate__", "with_traceback",
      "add_note", "__suppress_context__", "__dict__", "__traceback__", "__context__", "__cause__",
      "__doc__"]
  | "KeyError" => some ["__init__", "__new__", "__doc__", "__str__"]
  | "AttributeError" | "NameError" => some ["__doc__", "__init__", "__str__", "name", "obj",
      "__getstate__", "__reduce__"]
  | "UnicodeEncodeError" => some ["__init__", "__new__", "__doc__", "__str__", "encoding", "object",
      "start", "end", "reason"]
  | "type" => some ["__new__", "__init__", "__call__", "__repr__", "__getattribute__",
      "__setattr__", "__delattr__", "__name__", "__qualname__", "__module__", "__bases__",
      "__mro__", "__dict__", "__doc__", "__base__", "__basicsize__", "__dictoffset__", "__flags__",
      "__itemsize__", "__weakrefoffset__", "__text_signature__", "__abstractmethods__",
      "__annotations__", "__instancecheck__", "__subclasscheck__", "__subclasses__",
      "__prepare__", "__sizeof__", "__dir__", "__or__", "__ror__", "mro"]
  | "abc.ABC" => some abcMeta
  | "typing.Generic" => some ["__slots__", "__class_getitem__", "__init_subclass__",
      "_is_protocol", "__doc__", "__module__"]
  | "collections.abc.Sequence" => some (["__getitem__", "__iter__", "__contains__",
      "__reversed__", "index", "count", "__reversed__"] ++ abcMeta)
  | "collections.abc.Reversible" => some (["__reversed__", "__subclasshook__"] ++ abcMeta)
  | "collections.abc.Collection" => some (["__subclasshook__"] ++ abcMeta)
  | "collections.abc.Sized" => some (["__len__", "__subclasshook__"] ++ abcMeta)
  | "collections.abc.Iterable" => some (["__iter__", "__subclasshook__", "__class_getitem__"] ++ abcMeta)
  | "collections.abc.Container" => some (["__contains__", "__subclasshook__", "__class_getitem__"] ++ abcMeta)
  | n => if simpleExc n then some ["__init__", "__new__", "__doc__"] else none

/-- Class-level attributes the model implements on built-in classes, as built-in callables. -/
def biClassAttr (cls name : String) : Option Val :=
  if cls == "AttributeError" || cls == "NameError" then
    match name with
    | "__init__" => some (.bi "AttributeError.__init__")
    | "__str__" => some (.bi "BaseException.__str__")
    | "__doc__" => some .none
    | _ => none
  else if cls == "UnicodeEncodeError" then
    if name == "__str__" then some (.bi "UnicodeEncodeError.__str__") else none
  else if simpleExc cls || cls == "KeyError" then
    match name with
    | "__init__" => some (.bi "BaseException.__init__")
    | "__new__" => some (.bi "BaseException.__new__")
    | "__doc__" => some .none
    | "__str__" => if cls == "KeyError" then some (.bi "KeyError.__str__") else none
    | _ => none
  else
  match cls, name with
  | "object", "__init__" => some (.bi "object.__init__")
  | "object", "__new__" => some (.bi "object.__new__")
  | "object", "__setattr__" => some (.bi "object.__setattr__")
  | "object", "__delattr__" => some (.bi "object.__delattr__")
  | "object", "__getattribute__" => some (.bi "object.__getattribute__")
  | "object", "__eq__" => some (.bi "object.__eq__")
  | "object", "__ne__" => some (.bi "object.__ne__")
  | "object", "__repr__" => some (.bi "object.__repr__")
  | "object", "__str__" => some (.bi "object.__str__")
  | "object", "__hash__" => some (.bi "object.__hash__")
  | "object", "__init_subclass__" => some (.bi "object.__init_subclass__")
  | "object", "__doc__" => some (.str "The base class of the class hierarchy.\n\nWhen called, it accepts no arguments and returns a new featureless\ninstance that has no instance attributes and cannot be given any.\n")
  | "BaseException", "__init__" => some (.bi "BaseException.__init__")
  | "BaseException", "__new__" => some (.bi "BaseException.__new__")
  | "BaseException", "__str__" => some (.bi "BaseException.__str__")
  | "BaseException", "__repr__" => some (.bi "BaseException.__repr__")
  | "BaseException", "__getattribute__" => some (.bi "object.__getattribute__")
  | "BaseException", "__setattr__" => some (.bi "object.__setattr__")
  | "BaseException", "__delattr__" => some (.bi "object.__delattr__")
  | "type", "__new__" => some (.bi "type.__new__")
  | "type", "__init__" => some (.bi "type.__init__")
  | "type", "__call__" => some (.bi "type.__call__")
  | "type", "__repr__" => some (.bi "type.__repr__")
  | "type", "__getattribute__" => some (.bi "object.__getattribute__")
  | "type", "__setattr__" => some (.bi "type.__setattr__")
  | "collections.abc.Sequence", "__iter__" => some (.bi "Sequence.__iter__")
  | "collections.abc.Sequence", "__contains__" => some (.bi "Sequence.__contains__")
  | "collections.abc.Sequence", "__reversed__" => some (.bi "Sequence.__reversed__")
  | "collections.abc.Sequence", "index" => some (.bi "Sequence.index")
  | "collections.abc.Sequence", "count" => some (.bi "Sequence.count")
  -- `Generic.__init_subclass__` records type parameters (`__parameters__`, a dunder the model
  -- refuses to read); for the rest it is `object`'s.
  | "typing.Generic", "__init_subclass__" => some (.bi "object.__init_subclass__")
  | _, "__slots__" => if cls.startsWith "collections.abc." || cls == "abc.ABC" || cls == "typing.Generic" then some (.tuple #[]) else none
  | _, _ => none

/-- Attributes BaseException keeps per instance (in the model, in the instance's attributes). -/
def excInstAttrs : List String := ["args"]

/-! ## Types and the MRO -/

/-- `type(v)`. -/
def typeOf (v : Val) : HeapM Val := do
  match v with
  | .none => return .bi "NoneType"
  | .bool _ => return .bi "bool"
  | .int _ => return .bi "int"
  | .float _ => return .bi "float"
  | .str _ => return .bi "str"
  | .bytes _ => return .bi "bytes"
  | .tuple _ => return .bi "tuple"
  | .bi n =>
    if isBiClass n then return .bi "type"
    else if n == "NotImplemented" then return .bi "NotImplementedType"
    else if n == "Ellipsis" then return .bi "ellipsis"
    else return .bi "builtin_function_or_method"
  | .ext n => unsup s!"type of an import ({n})"
  | .unbound => unsup "type of an unbound local"
  | .ref a =>
    match ← load a with
    | .list _ => return .bi "list"
    | .dict .. => return .bi "dict"
    | .set _ _ fr => return .bi (if fr then "frozenset" else "set")
    | .bytearray _ => return .bi "bytearray"
    | .func .. => return .bi "function"
    | .bound .. => return .bi "method"
    | .cls c => return c.metacls
    | .inst c _ => return c
    | .module .. => return .bi "module"
    | .staticm _ => return .bi "staticmethod"
    | .classm _ => return .bi "classmethod"
    | .prop .. => return .bi "property"
    | .superObj .. => return .bi "super"
    | .slice .. => return .bi "slice"
    | .range .. => return .bi "range"
    | .iter (.gen _) => return .bi "generator"
    | .iter _ => unsup "type of a built-in iterator"
    | .partialBi .. => unsup "type of a partially applied built-in"
    | .extObj t => unsup s!"type of an untranslated object ({t})"
    | .cell _ => unsup "type of a cell"
    | .dview .. => unsup "type of a dict view"

/-- Class identity. -/
def sameClass (a b : Val) : Bool :=
  match a, b with
  | .ref x, .ref y => x == y
  | .bi x, .bi y => x == y
  | _, _ => false

def mroOf (c : Val) : HeapM (Array Val) := do
  match c with
  | .bi n => match biMro n with
    | some l => return (l.map Val.bi).toArray
    | none => unsup s!"{n} is not a class of the model"
  | .ref a => match ← load a with
    | .cls ci => return ci.mro
    | _ => throwPy "TypeError" "not a class"
  | _ => unsup "MRO of a value that is not a class"

def isClass (v : Val) : HeapM Bool := do
  match v with
  | .bi n => return isBiClass n
  | .ref a => return ((← load a) matches .cls _)
  | _ => return false

def classInfo (c : Val) : HeapM (Option ClassInfo) := do
  match c with
  | .ref a => match ← load a with
    | .cls ci => return some ci
    | _ => return none
  | _ => return none

def className (c : Val) : HeapM String := do
  match c with
  | .bi n => return biShortName n
  | .ref a => match ← load a with
    | .cls ci => return ci.name
    | _ => unsup "name of a non-class"
  | _ => unsup "name of a non-class"

def isSubclass (c base : Val) : HeapM Bool := do
  return (← mroOf c).any (sameClass · base)

def isInst (v cls : Val) : HeapM Bool := do isSubclass (← typeOf v) cls

def typeName (v : Val) : HeapM String := do className (← typeOf v)

/-- C3 linearisation of a class with these bases (each base's MRO already known). -/
def c3 (self : Val) (bases : Array Val) : HeapM (Array Val) := do
  let mut seqs : Array (List Val) := #[]
  for b in bases do seqs := seqs.push (← mroOf b).toList
  seqs := seqs.push bases.toList
  let mut out : Array Val := #[self]
  for _ in [0:10000] do
    seqs := seqs.filter (!·.isEmpty)
    if seqs.isEmpty then return out
    let mut pick : Option Val := none
    for s in seqs do
      let h := s.head!
      if !(seqs.any fun t => t.tail.any (sameClass · h)) then
        pick := some h; break
    match pick with
    | none => throwPy "TypeError" "Cannot create a consistent method resolution order (MRO) for bases"
    | some h =>
      out := out.push h
      seqs := seqs.map fun s => if sameClass s.head! h then s.tail else s
  unsup "MRO too long"

/-! ## Attribute lookup along an MRO -/

/-- `name` in the namespaces along `mro`: the value and the class it was found on. `unsup` when a
built-in class on the way has that attribute but the model does not implement it. -/
def lookupMro (mro : Array Val) (name : String) : HeapM (Option (Val × Val)) := do
  for c in mro do
    match c with
    | .ref a =>
      match ← load a with
      | .cls ci => if let some v := lookupStr ci.ns name then return some (v, c)
      | _ => pure ()
    | .bi n =>
      match biOwnNames n with
      | none => unsup s!"attribute {name} of built-in class {n}"
      | some names =>
        if names.contains name then
          match biClassAttr n name with
          | some v => return some (v, c)
          | none => unsup s!"{biShortName n}.{name}"
    | _ => pure ()
  return none

/-- `name` defined by a translated class along `mro` (built-in classes skipped): for asking
whether user code overrides a slot. -/
def lookupUser (mro : Array Val) (name : String) : HeapM (Option (Val × Val)) := do
  for c in mro do
    if let .ref a := c then
      if let .cls ci ← load a then
        if let some v := lookupStr ci.ns name then return some (v, c)
  return none

def lookupType (v : Val) (name : String) : HeapM (Option Val) := do
  return (← lookupMro (← mroOf (← typeOf v)) name).map (·.1)

/-- Whether a user-defined (translated) method `name` exists on `v`'s type: a `func` in a user
class's namespace (not a built-in default). -/
def userMethod (v : Val) (name : String) : HeapM (Option Val) := do
  let t ← typeOf v
  match t with
  | .bi _ => return none
  | _ =>
    match ← lookupMro (← mroOf t) name with
    | some (f, .ref _) => return some f
    | _ => return none

/-! ## Calls -/

/-- Call a value. Calls that need more than one step go back through `d`. -/
def callV (d : Dispatch) (f : Val) (args : Array Val) (kw : Array (String × Val) := #[]) : PY Val := do
  match f with
  | .bi n => d (.builtin n) args kw
  | .ext n => (← read) n args kw
  | .ref a =>
    match ← load a with
    | .func m fid _ _ cap defs gen =>
      if gen then alloc (.iter (.gen (.fresh m fid cap defs args kw)))
      else d (.user m fid cap defs) args kw
    | .bound self g =>
      match g with
      | .bi n => d (.builtin n) (#[self] ++ args) kw
      | .ext n => (← read) n (#[self] ++ args) kw
      | g => d (.builtin "call") (#[g, self] ++ args) kw
    | .cls _ => d (.builtin "type.__call__") (#[f] ++ args) kw
    | .partialBi n a k => d (.builtin n) (a ++ args) (k ++ kw)
    | .inst .. => d (.builtin "call.__call__") (#[f] ++ args) kw
    | .extObj t => unsup s!"calling an untranslated object ({t})"
    | _ => throwPy "TypeError" s!"'{← typeName f}' object is not callable"
  | _ => throwPy "TypeError" s!"'{← typeName f}' object is not callable"

/-- Bind `self` for a value found on `v`'s type (a method, a static or class method, a built-in
method). Properties are called. -/
def bindFound (d : Dispatch) (f self : Val) (owner : Val) : PY Val := do
  match f with
  | .ref a =>
    match ← load a with
    | .func .. => alloc (.bound self f)
    | .staticm g => return g
    | .classm g => do alloc (.bound (← typeOf self) g)
    | .prop g _ _ =>
      if g matches .none then throwPy "AttributeError" "unreadable attribute"
      callV d g #[self]
    | .inst c _ =>
      if (← lookupMro (← mroOf c) "__get__").isSome then unsup "a user-defined descriptor"
      return f
    | _ => return f
  | .bi n =>
    if n.endsWith ".__new__" then return f
    let _ := owner
    alloc (.bound self f)
  | _ => return f

/-- Methods of built-in value types, by type name: those the model implements. -/
def biMethods (t : String) : List String :=
  match t with
  | "str" => ["lower", "upper", "strip", "lstrip", "rstrip", "split", "rsplit", "join", "encode",
      "format", "startswith", "endswith", "replace", "find", "rfind", "index", "rindex", "count",
      "title", "isdigit", "isalpha", "isalnum", "isspace", "islower", "isupper", "partition",
      "rpartition", "splitlines", "zfill", "removeprefix", "removesuffix", "isascii"]
  | "bytes" | "bytearray" => ["lower", "upper", "strip", "lstrip", "rstrip", "split", "rsplit",
      "join", "decode", "startswith", "endswith", "replace", "find", "rfind", "index", "rindex",
      "count", "title", "isdigit", "isalpha", "isalnum", "isspace", "islower", "isupper",
      "partition", "rpartition", "hex", "removeprefix", "removesuffix", "isascii"] ++
      (if t == "bytearray" then ["append", "extend", "pop", "clear", "copy", "insert"] else [])
  | "list" => ["append", "extend", "pop", "insert", "remove", "index", "count", "reverse", "copy",
      "clear", "sort"]
  | "tuple" => ["index", "count"]
  | "dict" => ["get", "items", "keys", "values", "pop", "setdefault", "update", "copy", "clear",
      "popitem"]
  | "set" | "frozenset" => ["add", "discard", "remove", "pop", "update", "union", "intersection",
      "difference", "issubset", "issuperset", "copy", "clear", "isdisjoint",
      "symmetric_difference"]
  | "int" | "bool" => ["bit_length", "to_bytes"]
  | "property" => ["setter", "getter", "deleter"]
  | "generator" | "iterator" => ["__next__", "__iter__"]
  | _ => []

/-- Every attribute name CPython 3.10 gives these built-in types (non-dunder). A missing name not
listed is an `AttributeError`; a listed one the model lacks is `unsup`. -/
def biAllNames (t : String) : List String :=
  match t with
  | "str" => ["capitalize", "casefold", "center", "count", "encode", "endswith", "expandtabs",
      "find", "format", "format_map", "index", "isalnum", "isalpha", "isascii", "isdecimal",
      "isdigit", "isidentifier", "islower", "isnumeric", "isprintable", "isspace", "istitle",
      "isupper", "join", "ljust", "lower", "lstrip", "maketrans", "partition", "removeprefix",
      "removesuffix", "replace", "rfind", "rindex", "rjust", "rpartition", "rsplit", "rstrip",
      "split", "splitlines", "startswith", "strip", "swapcase", "title", "translate", "upper",
      "zfill"]
  | "bytes" | "bytearray" => ["capitalize", "center", "count", "decode", "endswith", "expandtabs",
      "find", "fromhex", "hex", "index", "isalnum", "isalpha", "isascii", "isdigit", "islower",
      "isspace", "istitle", "isupper", "join", "ljust", "lower", "lstrip", "maketrans",
      "partition", "removeprefix", "removesuffix", "replace", "rfind", "rindex", "rjust",
      "rpartition", "rsplit", "rstrip", "split", "splitlines", "startswith", "strip", "swapcase",
      "title", "translate", "upper", "zfill"] ++
      (if t == "bytearray" then ["append", "clear", "copy", "extend", "insert", "pop", "remove", "reverse"] else [])
  | "list" => ["append", "clear", "copy", "count", "extend", "index", "insert", "pop", "remove",
      "reverse", "sort"]
  | "tuple" => ["count", "index"]
  | "dict" => ["clear", "copy", "fromkeys", "get", "items", "keys", "pop", "popitem",
      "setdefault", "update", "values"]
  | "set" => ["add", "clear", "copy", "difference", "difference_update", "discard",
      "intersection", "intersection_update", "isdisjoint", "issubset", "issuperset", "pop",
      "remove", "symmetric_difference", "symmetric_difference_update", "union", "update"]
  | "int" | "bool" => ["is_integer", "as_integer_ratio", "bit_count", "bit_length", "conjugate", "denominator",
      "from_bytes", "imag", "numerator", "real", "to_bytes"]
  | "float" => ["as_integer_ratio", "conjugate", "fromhex", "hex", "imag", "is_integer", "real"]
  | "NoneType" => []
  | _ => []

/-- Dunder names of built-in value types in CPython 3.10, plus later additions (`__getstate__`,
`__buffer__`, …): a dunder outside this list is an exact `AttributeError`. -/
def biDunders (t : String) : List String :=
  let later := ["__getstate__", "__buffer__", "__release_buffer__", "__bytes__", "__class_getitem__"]
  match t with
  | "str" => later ++ ["__add__", "__class__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__getnewargs__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mod__", "__mul__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__rmod__", "__rmul__", "__setattr__", "__sizeof__", "__str__", "__subclasshook__"]
  | "bytes" => later ++ ["__add__", "__class__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__getnewargs__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mod__", "__mul__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__rmod__", "__rmul__", "__setattr__", "__sizeof__", "__str__", "__subclasshook__"]
  | "bytearray" => later ++ ["__add__", "__alloc__", "__class__", "__contains__", "__delattr__", "__delitem__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__gt__", "__hash__", "__iadd__", "__imul__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mod__", "__mul__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__rmod__", "__rmul__", "__setattr__", "__setitem__", "__sizeof__", "__str__", "__subclasshook__"]
  | "list" => later ++ ["__add__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__delitem__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__gt__", "__hash__", "__iadd__", "__imul__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mul__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__reversed__", "__rmul__", "__setattr__", "__setitem__", "__sizeof__", "__str__", "__subclasshook__"]
  | "tuple" => later ++ ["__add__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__getnewargs__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__mul__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__rmul__", "__setattr__", "__sizeof__", "__str__", "__subclasshook__"]
  | "dict" => later ++ ["__class__", "__class_getitem__", "__contains__", "__delattr__", "__delitem__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__getitem__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__ior__", "__iter__", "__le__", "__len__", "__lt__", "__ne__", "__new__", "__or__", "__reduce__", "__reduce_ex__", "__repr__", "__reversed__", "__ror__", "__setattr__", "__setitem__", "__sizeof__", "__str__", "__subclasshook__"]
  | "set" => later ++ ["__and__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__gt__", "__hash__", "__iand__", "__init__", "__init_subclass__", "__ior__", "__isub__", "__iter__", "__ixor__", "__le__", "__len__", "__lt__", "__ne__", "__new__", "__or__", "__rand__", "__reduce__", "__reduce_ex__", "__repr__", "__ror__", "__rsub__", "__rxor__", "__setattr__", "__sizeof__", "__str__", "__sub__", "__subclasshook__", "__xor__"]
  | "frozenset" => later ++ ["__and__", "__class__", "__class_getitem__", "__contains__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__iter__", "__le__", "__len__", "__lt__", "__ne__", "__new__", "__or__", "__rand__", "__reduce__", "__reduce_ex__", "__repr__", "__ror__", "__rsub__", "__rxor__", "__setattr__", "__sizeof__", "__str__", "__sub__", "__subclasshook__", "__xor__"]
  | "int" => later ++ ["__abs__", "__add__", "__and__", "__bool__", "__ceil__", "__class__", "__delattr__", "__dir__", "__divmod__", "__doc__", "__eq__", "__float__", "__floor__", "__floordiv__", "__format__", "__ge__", "__getattribute__", "__getnewargs__", "__gt__", "__hash__", "__index__", "__init__", "__init_subclass__", "__int__", "__invert__", "__le__", "__lshift__", "__lt__", "__mod__", "__mul__", "__ne__", "__neg__", "__new__", "__or__", "__pos__", "__pow__", "__radd__", "__rand__", "__rdivmod__", "__reduce__", "__reduce_ex__", "__repr__", "__rfloordiv__", "__rlshift__", "__rmod__", "__rmul__", "__ror__", "__round__", "__rpow__", "__rrshift__", "__rshift__", "__rsub__", "__rtruediv__", "__rxor__", "__setattr__", "__sizeof__", "__str__", "__sub__", "__subclasshook__", "__truediv__", "__trunc__", "__xor__"]
  | "bool" => later ++ ["__abs__", "__add__", "__and__", "__bool__", "__ceil__", "__class__", "__delattr__", "__dir__", "__divmod__", "__doc__", "__eq__", "__float__", "__floor__", "__floordiv__", "__format__", "__ge__", "__getattribute__", "__getnewargs__", "__gt__", "__hash__", "__index__", "__init__", "__init_subclass__", "__int__", "__invert__", "__le__", "__lshift__", "__lt__", "__mod__", "__mul__", "__ne__", "__neg__", "__new__", "__or__", "__pos__", "__pow__", "__radd__", "__rand__", "__rdivmod__", "__reduce__", "__reduce_ex__", "__repr__", "__rfloordiv__", "__rlshift__", "__rmod__", "__rmul__", "__ror__", "__round__", "__rpow__", "__rrshift__", "__rshift__", "__rsub__", "__rtruediv__", "__rxor__", "__setattr__", "__sizeof__", "__str__", "__sub__", "__subclasshook__", "__truediv__", "__trunc__", "__xor__"]
  | "float" => later ++ ["__abs__", "__add__", "__bool__", "__ceil__", "__class__", "__delattr__", "__dir__", "__divmod__", "__doc__", "__eq__", "__float__", "__floor__", "__floordiv__", "__format__", "__ge__", "__getattribute__", "__getformat__", "__getnewargs__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__int__", "__le__", "__lt__", "__mod__", "__mul__", "__ne__", "__neg__", "__new__", "__pos__", "__pow__", "__radd__", "__rdivmod__", "__reduce__", "__reduce_ex__", "__repr__", "__rfloordiv__", "__rmod__", "__rmul__", "__round__", "__rpow__", "__rsub__", "__rtruediv__", "__setattr__", "__setformat__", "__sizeof__", "__str__", "__sub__", "__subclasshook__", "__truediv__", "__trunc__"]
  | "NoneType" => later ++ ["__bool__", "__class__", "__delattr__", "__dir__", "__doc__", "__eq__", "__format__", "__ge__", "__getattribute__", "__gt__", "__hash__", "__init__", "__init_subclass__", "__le__", "__lt__", "__ne__", "__new__", "__reduce__", "__reduce_ex__", "__repr__", "__setattr__", "__sizeof__", "__str__", "__subclasshook__"]
  | _ => []

/-- Attribute lookup on a value of a built-in type. -/
def biValueAttr (v : Val) (t name : String) : HeapM Val := do
  if (biMethods t).contains name then return ← alloc (.bound v (.bi s!"{t}.{name}"))
  if name == "__class__" then return .bi t
  if (biAllNames t).contains name || (biDunders t).contains name then unsup s!"{t}.{name}"
  if name.startsWith "__" && (biDunders t).isEmpty then unsup s!"{t}.{name}"
  throwPy "AttributeError" s!"'{t}' object has no attribute '{name}'"

def attrErrorInst (cname name : String) : HeapM Val :=
  throwPy "AttributeError" s!"'{cname}' object has no attribute '{name}'"

/-- `getattr(v, name)`. -/
def getAttr (d : Dispatch) (v : Val) (name : String) : PY Val := do
  match v with
  | .ext n => return .ext s!"{n}.{name}"
  | .bi n =>
    if isBiClass n then
      if name == "__name__" then return .str (biShortName n)
      if name == "__qualname__" then return .str (biShortName n)
      if (biAllNames n).contains name then unsup s!"{n}.{name}"
      match ← lookupMro ((← mroOf v)) name with
      | some (f, _) => return f
      | none =>
        match ← lookupMro ((← mroOf (.bi "type"))) name with
        | some _ => unsup s!"{n}.{name} through type"
        | none => throwPy "AttributeError" s!"type object '{biShortName n}' has no attribute '{name}'"
    else if name == "__name__" then return .str ((n.splitOn ".").getLast!)
    else unsup s!"attribute {name} of built-in {n}"
  | .ref a =>
    match ← load a with
    | .inst c attrs =>
      if name == "__class__" then return c
      if name == "__dict__" || name == "__weakref__" then unsup name
      let mro ← mroOf c
      if excInstAttrs.contains name then
        if let some x := lookupStr attrs name then return x
      if (← lookupMro mro "__getattribute__").any (fun (_, o) => !(o matches .bi _)) then
        unsup "a class with __getattribute__"
      let found ← lookupMro mro name
      if let some (f, _) := found then
        if let .ref fa := f then
          if let .prop .. ← load fa then return ← bindFound d f v c
      if let some x := lookupStr attrs name then return x
      match found with
      | some (f, owner) => bindFound d f v owner
      | none =>
        if let some (g, _) ← lookupMro mro "__getattr__" then
          return ← callV d (← bindFound d g v c) #[.str name]
        attrErrorInst (← className c) name
    | .cls ci =>
      match name with
      | "__name__" => return .str ci.name
      | "__qualname__" => return .str ci.qualname
      | "__module__" => return .str ci.module
      | "__class__" => return ci.metacls
      | "__mro__" => return .tuple ci.mro
      | "__bases__" => return .tuple ci.bases
      | "__dict__" => unsup "a class __dict__"
      | _ =>
      let metaMro ← mroOf ci.metacls
      if let some (mf, _) ← lookupMro metaMro name then
        if let .ref ma := mf then
          if let .prop .. ← load ma then unsup "a property on a metaclass"
      match ← lookupMro ci.mro name with
      | some (f, _) =>
        match f with
        | .ref fa =>
          match ← load fa with
          | .staticm g => return g
          | .classm g => alloc (.bound v g)
          | .inst c2 _ =>
            if (← lookupMro (← mroOf c2) "__get__").isSome then unsup "a user-defined descriptor"
            return f
          | _ => return f
        | _ => return f
      | none =>
        match ← lookupMro metaMro name with
        | some (f, owner) => bindFound d f v owner
        | none =>
          if name == "__doc__" then return .none
          throwPy "AttributeError" s!"type object '{ci.name}' has no attribute '{name}'"
    | .module _ mname gs =>
      match lookupStr gs name with
      | some x => return x
      | none =>
        if name.startsWith "__" then unsup s!"module attribute {name}"
        throwPy "AttributeError" s!"module '{mname}' has no attribute '{name}'"
    | .func _ _ n q _ _ _ =>
      if name == "__name__" then return .str n
      if name == "__qualname__" then return .str q
      unsup s!"function attribute {name}"
    | .bound self f =>
      if name == "__self__" then return self
      if name == "__func__" then return f
      unsup s!"method attribute {name}"
    | .superObj start obj =>
      -- The MRO after `start`, of `obj`'s type (or of `obj` itself when it is a class).
      let objIsCls ← isClass obj
      let base ← if objIsCls then pure obj else typeOf obj
      let mro ← mroOf base
      let i := (mro.findIdx? (sameClass · start)).getD mro.size
      match ← lookupMro (mro.extract (i + 1) mro.size) name with
      | some (f, owner) =>
        if objIsCls then
          match f with
          | .ref fa => match ← load fa with
            | .classm g => alloc (.bound obj g)
            | .staticm g => return g
            | _ => return f
          | _ => return f
        else bindFound d f obj owner
      | none =>
        throwPy "AttributeError" s!"'super' object has no attribute '{name}'"
    | .extObj _ => alloc (.bound v (.ext name))
    | .list _ => biValueAttr v "list" name
    | .dict .. => biValueAttr v "dict" name
    | .set _ _ fr => biValueAttr v (if fr then "frozenset" else "set") name
    | .bytearray _ => biValueAttr v "bytearray" name
    | .prop g s _ =>
      if name == "fget" then return g
      if name == "fset" then return s
      biValueAttr v "property" name
    | .iter (.gen _) => biValueAttr v "generator" name
    | .iter _ => biValueAttr v "iterator" name
    | .staticm f | .classm f =>
      if name == "__func__" then return f
      unsup s!"attribute {name} of a static or class method"
    | _ => unsup s!"attribute {name} of a built-in object"
  | .none => biValueAttr v "NoneType" name
  | .bool _ => biValueAttr v "bool" name
  | .int _ => biValueAttr v "int" name
  | .float _ => biValueAttr v "float" name
  | .str _ => biValueAttr v "str" name
  | .bytes _ => biValueAttr v "bytes" name
  | .tuple _ => biValueAttr v "tuple" name
  | .unbound => unsup "attribute of an unbound local"

/-- Call method `name` of `v` (Python's `LOAD_METHOD`/`CALL_METHOD`: no bound object is made). -/
def callMethod (d : Dispatch) (v : Val) (name : String) (args : Array Val) (kw : Array (String × Val) := #[]) : PY Val := do
  let direct : Option String ← match v with
    | .str _ => pure (some "str") | .bytes _ => pure (some "bytes") | .tuple _ => pure (some "tuple")
    | .ref a => do
      match ← load a with
      | .list _ => pure (some "list") | .dict .. => pure (some "dict")
      | .set _ _ fr => pure (some (if fr then "frozenset" else "set")) | .bytearray _ => pure (some "bytearray")
      | _ => pure none
    | _ => pure none
  match direct with
  | some t =>
    if (biMethods t).contains name then return ← d (.builtin s!"{t}.{name}") (#[v] ++ args) kw
    callV d (← getAttr d v name) args kw
  | none => callV d (← getAttr d v name) args kw

/-- Call special method `name` looked up on the type (as the interpreter does), if there is one. -/
def callSpecial (d : Dispatch) (v : Val) (name : String) (args : Array Val) : PY (Option Val) := do
  match ← lookupMro (← mroOf (← typeOf v)) name with
  | none => return none
  | some (f, owner) =>
    match f with
    | .none => return none
    | _ => return some (← callV d (← bindFound d f v owner) args)

/-! ## Setting attributes -/

/-- The `__slots__` of a class namespace: `none` when it has none (instances get a `__dict__`). -/
def slotsOf (ci : ClassInfo) : HeapM (Option (Array String)) := do
  match lookupStr ci.ns "__slots__" with
  | none => return none
  | some (.str s) => return some #[s]
  | some (.tuple xs) => return some (xs.filterMap fun x => match x with | .str s => some s | _ => none)
  | some (.ref a) =>
    match ← load a with
    | .list xs => return some (xs.filterMap fun x => match x with | .str s => some s | _ => none)
    | _ => unsup "__slots__ of an unexpected kind"
  | some _ => unsup "__slots__ of an unexpected kind"

/-- Whether instances of a class with this MRO may hold attribute `name`. -/
def slotAllows (mro : Array Val) (name : String) : HeapM Bool := do
  let mut slots : Array String := #[]
  for c in mro do
    match c with
    | .bi n => if biHasDict n then return true
    | .ref a =>
      match ← load a with
      | .cls ci =>
        match ← slotsOf ci with
        | none => return true
        | some s =>
          if s.contains "__dict__" then return true
          slots := slots ++ s
      | _ => pure ()
    | _ => pure ()
  return slots.contains name

/-- `object.__setattr__`: data descriptors, then the instance's own attributes. -/
def genericSetAttr (d : Dispatch) (v : Val) (name : String) (x : Val) : PY Unit := do
  match v with
  | .ref a =>
    match ← load a with
    | .inst c _ =>
      let mro ← mroOf c
      if name == "__class__" then
        match ← classInfo x with
        | some _ => store a (.inst x (match ← load a with | .inst _ ats => ats | _ => #[])); return
        | none => unsup "__class__ assignment to a built-in class"
      if let some (f, _) ← lookupMro mro name then
        if let .ref fa := f then
          match ← load fa with
          | .prop _ s _ =>
            if s matches .none then unsup "assigning a property without a setter (message varies by version)"
            discard <| callV d s #[v, x]; return
          | .inst c2 _ =>
            if (← lookupMro (← mroOf c2) "__set__").isSome then unsup "a user-defined descriptor"
          | _ => pure ()
      if !(← slotAllows mro name) then
        throwPy "AttributeError" s!"'{← className c}' object has no attribute '{name}'"
      match ← load a with
      | .inst c attrs => store a (.inst c (setStr attrs name x))
      | _ => unsup "instance"
    | .cls ci =>
      if name == "__class__" then
        if (← classInfo x).isNone && !(x matches .bi "type") then unsup "__class__ of a class set to a built-in"
        store a (.cls { ci with metacls := x }); return
      if (← lookupUser (← mroOf ci.metacls) "__setattr__").isSome then
        unsup "a metaclass __setattr__"
      store a (.cls { ci with ns := setStr ci.ns name x })
    | .module i n gs => store a (.module i n (setStr gs name x))
    | .extObj t => unsup s!"setting an attribute of an untranslated object ({t})"
    | _ => unsup s!"setting attribute {name} of a built-in object"
  | _ => unsup s!"setting attribute {name} of a built-in value"

/-- `setattr(v, name, x)` / `v.name = x`. -/
def setAttr (d : Dispatch) (v : Val) (name : String) (x : Val) : PY Unit := do
  if let .ref a := v then
    if let .inst c _ ← load a then
      if let some (f, owner) ← lookupMro (← mroOf c) "__setattr__" then
        if !(owner matches .bi _) then
          discard <| callV d (← bindFound d f v owner) #[.str name, x]
          return
  genericSetAttr d v name x

def delAttr (d : Dispatch) (v : Val) (name : String) : PY Unit := do
  match v with
  | .ref a =>
    match ← load a with
    | .inst c attrs =>
      if let some (f, owner) ← lookupMro (← mroOf c) "__delattr__" then
        if !(owner matches .bi _) then
          discard <| callV d (← bindFound d f v owner) #[.str name]
          return
      if (← lookupMro (← mroOf c) name).isSome then unsup "deleting a class-level attribute through an instance"
      if (lookupStr attrs name).isNone then
        throwPy "AttributeError" s!"'{← className c}' object has no attribute '{name}'"
      store a (.inst c (attrs.filter (·.1 != name)))
    | .module i n gs => store a (.module i n (gs.filter (·.1 != name)))
    | _ => unsup s!"deleting attribute {name}"
  | _ => unsup s!"deleting attribute {name}"

/-! ## Arguments -/

/-- Bind call arguments to parameter slots: positional parameters (`npos`, the first `nposonly`
positional-only), then `*args` (if `hasVar`), then keyword-only ones, then `**kwargs` (if `hasKw`).
`names` are the positional then keyword-only names; `defs` their defaults. Binding errors are
`TypeError`s whose wording varies across CPython versions, so they are `unsup`. -/
def bindArgs (fname : String) (names : Array String) (nposonly npos : Nat) (hasVar : Bool)
    (hasKw : Bool) (defs : Array (Option Val)) (args : Array Val) (kw : Array (String × Val)) :
    HeapM (Array Val) := do
  let nkwonly := names.size - npos
  let mut slots : Array (Option Val) := Array.replicate names.size none
  for i in [0:min npos args.size] do slots := slots.set! i (some args[i]!)
  let extra := if args.size > npos then args.extract npos args.size else #[]
  if !extra.isEmpty && !hasVar then unsup s!"{fname}() given too many positional arguments"
  let mut kwd : Array (Val × Val) := #[]
  for (k, v) in kw do
    match names.findIdx? (· == k) with
    | some i =>
      if i < nposonly then
        if hasKw then kwd := kwd.push (.str k, v)
        else unsup s!"{fname}() given a positional-only argument by keyword"
      else
        if slots[i]!.isSome then unsup s!"{fname}() given argument {k} twice"
        slots := slots.set! i (some v)
    | none =>
      if hasKw then kwd := kwd.push (.str k, v)
      else unsup s!"{fname}() given an unexpected keyword argument {k}"
  let mut out : Array Val := #[]
  for i in [0:names.size] do
    match slots[i]! with
    | some v => out := out.push v
    | none =>
      match defs[i]?.join with
      | some v => out := out.push v
      | none => unsup s!"{fname}() missing argument {names[i]!}"
    if i + 1 == npos && hasVar then out := out.push (.tuple extra)
  if npos == 0 && hasVar then out := #[.tuple extra] ++ out
  if hasKw then out := out.push (← alloc (.dict kwd 0))
  let _ := nkwonly
  return out

end PyLean
