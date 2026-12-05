/-!
# PyLean: Python semantics for code translated by `supercov-lean-py`

Translated functions are ordinary Lean functions in the `PY` monad: a heap, Python exceptions,
and calls into code that was not translated (imports), which the caller supplies (from
recordings, from a model, or from a proof's hypothesis).

Anything this library does not model is `Abrupt.unsup`, never a guess: a run either agrees with
CPython or says it is outside the model.
-/
namespace PyLean

abbrev Bytes := Array UInt8
/-- Heap address. -/
abbrev Ref := Nat

/-- Python values. Immutable built-in values are held directly; everything with identity or
mutability lives on the heap. -/
inductive Val where
  | none
  | bool (b : Bool)
  /-- `int`: unbounded. -/
  | int (i : Int)
  /-- `float`: IEEE binary64. -/
  | float (f : Float)
  /-- `str`: a sequence of code points. -/
  | str (s : String)
  | bytes (b : Bytes)
  | tuple (xs : Array Val)
  | ref (a : Ref)
  /-- A built-in function, type, method or constant of the model, by name (`len`, `int`,
  `TypeError`, `str.join`, `NotImplemented`, …). -/
  | bi (name : String)
  /-- A value from code that was not translated (an import), by its name. -/
  | ext (name : String)
  /-- Internal: a local variable not assigned yet. -/
  | unbound
  deriving Inhabited, Repr

/-- What `@dataclass` recorded about a class. -/
structure DcInfo where
  fields : Array String
  frozen : Bool
  eq : Bool
  deriving Inhabited, Repr

structure ClassInfo where
  name : String
  qualname : String
  module : String
  bases : Array Val
  /-- The method resolution order, starting with the class itself. -/
  mro : Array Val
  /-- The class namespace, in definition order. -/
  ns : Array (String × Val)
  /-- `type(cls)`. -/
  metacls : Val
  /-- Annotated names of the class body, in order. -/
  annotations : Array String := #[]
  dc : Option DcInfo := none
  deriving Inhabited, Repr

/-- A generator function's state. Generators run eagerly at their first `next` (see `Gen.lean`). -/
inductive GenSt where
  | fresh (m fid : Nat) (cap : Array Val) (defs : Array (Option Val)) (args : Array Val)
      (kw : Array (String × Val))
  | running
  /-- Produced values, the next index, and the exception the body ended with (raised after the
  last value; `none` for a normal end). -/
  | buffered (items : Array Val) (i : Nat) (exc : Option Val)
  deriving Inhabited, Repr

inductive IterSt where
  /-- Over a list or bytearray (live, by index, as CPython's iterators do), a tuple, str or bytes. -/
  | seq (src : Val) (i : Nat)
  /-- Over a dict: its version when created; `mode` 0 keys, 1 values, 2 items. -/
  | dict (d : Ref) (ver : Nat) (i : Nat) (mode : Nat)
  /-- Over a fixed sequence of values. -/
  | vals (xs : Array Val) (i : Nat)
  | range (cur stop step : Int)
  | enumerate (inner : Val) (n : Int)
  | zip (inners : Array Val)
  | gen (st : GenSt)
  deriving Inhabited, Repr

/-- Heap objects. -/
inductive Kind where
  | list (xs : Array Val)
  /-- Entries in insertion order; `ver` changes when the key set changes. -/
  | dict (es : Array (Val × Val)) (ver : Nat)
  | set (es : Array Val) (ver : Nat) (frozen : Bool)
  | bytearray (b : Bytes)
  /-- A variable shared by closures. -/
  | cell (v : Val)
  /-- A translated function: module index, function id, captured cells, defaults per parameter. -/
  | func (m fid : Nat) (name qualname : String) (cap : Array Val) (defs : Array (Option Val))
      (gen : Bool)
  | bound (self f : Val)
  | cls (c : ClassInfo)
  | inst (cls : Val) (attrs : Array (String × Val))
  | module (idx : Nat) (name : String) (globals : Array (String × Val))
  | iter (st : IterSt)
  | staticm (f : Val)
  | classm (f : Val)
  | prop (fget fset fdel : Val)
  /-- A built-in applied to some arguments already (`dataclass(frozen=True)`). -/
  | partialBi (name : String) (args : Array Val) (kw : Array (String × Val))
  | superObj (cls obj : Val)
  | slice (lo hi step : Val)
  | range (start stop step : Int)
  /-- An object of untranslated code, made by the caller's `Ext`; always truthy, and its
  attributes are calls back into `Ext`. -/
  | extObj (tag : String)
  /-- `dict.keys()` (mode 0), `values()` (1), `items()` (2): live views. -/
  | dview (d : Ref) (mode : Nat)
  deriving Inhabited, Repr

inductive Abrupt where
  /-- A Python exception in flight. -/
  | raise (v : Val)
  | unsup (why : String)
  | fuel
  deriving Inhabited, Repr

structure Heap where
  objs : Array Kind := #[]
  /-- Module objects by module index, once their initialisation started. -/
  modules : Array (Option Ref) := #[]
  /-- Values yielded by the eager generator bodies running now, innermost last. -/
  yields : Array (Array Val) := #[]
  /-- While a generator body runs eagerly: objects below this index existed before it; its
  reads and writes of them are recorded with the number of values yielded so far. -/
  genFloor : Option Nat := none
  genReads : Array (Ref × Nat) := #[]
  genWrites : Array (Ref × Nat) := #[]
  /-- Generators run eagerly but not consumed to the end, with what they read and wrote. CPython
  runs the body lazily: an access recorded at yield count `j` happens there during the
  `(j+1)`-th `next`. Until the consumer has received that value, another party reading what the
  body wrote, or writing what it read or wrote, could see a different order of effects, so it is
  outside the model. -/
  watched : Array (Ref × Array (Ref × Nat) × Array (Ref × Nat)) := #[]
  deriving Inhabited

abbrev HeapM := ExceptT Abrupt (StateM Heap)

/-- Calls into untranslated code: name, arguments, keyword arguments ↦ result.

An `Ext` also runs inside the eager run of a generator body (see `runGen`), where `genFloor` is
set: one with effects on objects it did not create must use `store` (which refuses there) or
refuse itself while `genFloor` is set. -/
abbrev Ext := String → Array Val → Array (String × Val) → HeapM Val

abbrev PY := ReaderT Ext HeapM

/-- Who a call goes to: a translated function, a built-in of the model, or a module's
top-level code. -/
inductive Callee where
  | user (m fid : Nat) (cap : Array Val) (defs : Array (Option Val))
  | builtin (name : String)
  | init (m : Nat)
  deriving Inhabited

/-- The package's call table, with one unit of fuel less than the caller. -/
abbrev Dispatch := Callee → Array Val → Array (String × Val) → PY Val

def unsup {α} {m} [MonadExceptOf Abrupt m] (why : String) : m α := throw (Abrupt.unsup why)

/-! ## The heap -/

def alloc (o : Kind) : HeapM Val := do
  let n := (← get).objs.size
  modify fun h => { h with objs := h.objs.push o }
  return .ref n

/-- How many values generator `g` has handed out (see `watched`). -/
def consumed (h : Heap) (g : Ref) : Nat :=
  match h.objs[g]? with
  | some (.iter (.gen (.buffered _ i _))) => i
  | _ => 0

/-- Whether `a` has an access by an unfinished generator that CPython would not have made yet. -/
def pending (h : Heap) (a : Ref) (writesOnly : Bool) : Bool :=
  h.watched.any fun (g, rs, ws) =>
    let i := consumed h g
    ws.any (fun (r, j) => r == a && i ≤ j) || (!writesOnly && rs.any (fun (r, j) => r == a && i ≤ j))

def yieldCount (h : Heap) : Nat := (h.yields.back?.map (·.size)).getD 0

/-- Record `a` at the current yield count (the latest access counts). -/
def recordAt (xs : Array (Ref × Nat)) (a : Ref) (n : Nat) : Array (Ref × Nat) :=
  match xs.findIdx? (·.1 == a) with
  | some i => xs.set! i (a, max n xs[i]!.2)
  | none => xs.push (a, n)

def load (a : Ref) : HeapM Kind := do
  let h ← get
  match h.objs[a]? with
  | none => unsup "dangling reference"
  | some o =>
    if !h.watched.isEmpty && pending h a true then
      unsup "reading an object an unfinished generator changes"
    if let some f := h.genFloor then
      if a < f then
        modify fun h => { h with genReads := recordAt h.genReads a (yieldCount h) }
    return o

def store (a : Ref) (o : Kind) : HeapM Unit := do
  let h ← get
  if !h.watched.isEmpty && pending h a false then
    unsup "changing an object an unfinished generator uses"
  if let some f := h.genFloor then
    if a < f then
      modify fun h => { h with genWrites := recordAt h.genWrites a (yieldCount h) }
  modify fun h => { h with objs := h.objs.set! a o }

/-! ## Cells and locals -/

def cellNew (v : Val) : HeapM Val := alloc (.cell v)

/-! ## Exceptions -/

/-- A new instance of a built-in exception class with `args`. -/
def newExc (cls : String) (args : Array Val) : HeapM Val :=
  alloc (.inst (.bi cls) #[("args", .tuple args)])

def throwPy {α} (cls : String) (msg : String) : HeapM α := do
  throw (.raise (← newExc cls #[.str msg]))

def cellGet (c : Val) (name : String) : HeapM Val := do
  match c with
  | .ref a =>
    match ← load a with
    | .cell .unbound => throwPy "NameError" s!"cannot access free variable '{name}' where it is not associated with a value in enclosing scope"
    | .cell v => return v
    | _ => unsup "cell"
  | _ => unsup "cell"

def cellSet (c v : Val) : HeapM Unit := do
  match c with
  | .ref a => store a (.cell v)
  | _ => unsup "cell"

/-- Read a local: `UnboundLocalError` before its first assignment. -/
def rd (v : Val) (name : String) : HeapM Val :=
  match v with
  | .unbound => throwPy "UnboundLocalError" s!"cannot access local variable '{name}' where it is not associated with a value"
  | v => pure v

/-! ## Small helpers -/

def isNone : Val → Bool | .none => true | _ => false

def Bytes.ofLatin1 (s : String) : Bytes := s.toList.toArray.map fun c => c.toNat.toUInt8

def Bytes.toLatin1 (b : Bytes) : String := String.ofList (b.toList.map fun u => Char.ofNat u.toNat)

def bytesLit (s : String) : Val := .bytes (Bytes.ofLatin1 s)

def lookupStr {α} (xs : Array (String × α)) (k : String) : Option α :=
  (xs.find? (·.1 == k)).map (·.2)

def setStr {α} (xs : Array (String × α)) (k : String) (v : α) : Array (String × α) :=
  match xs.findIdx? (·.1 == k) with
  | some i => xs.set! i (k, v)
  | none => xs.push (k, v)

end PyLean
