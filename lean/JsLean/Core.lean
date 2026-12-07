import JsLean.NumberString
import JsLean.FloatK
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

/-- UTF-8 bytes (valid, as a `String`'s are) to UTF-16 code units. Structural over the bytes and
consing (an `Array.push` is a walk to the end of a list in the kernel), so the kernel evaluates
it in linear time on a literal's `toByteArray`, which it builds about 20x cheaper than the
literal's `toList` (that decodes UTF-8 through `String`'s own proofs: a 400-character literal
took 4.5 s and gigabytes). -/
def Str.utf8Units : List UInt8 → List UInt16
  | [] => []
  | b :: t =>
    let b := b.toNat
    if b < 0x80 then b.toUInt16 :: Str.utf8Units t else
    match t with
    | c :: t =>
      if b < 0xE0 then ((b % 32) * 64 + c.toNat % 64).toUInt16 :: Str.utf8Units t else
      match t with
      | d :: t =>
        if b < 0xF0 then
          ((b % 16) * 4096 + (c.toNat % 64) * 64 + d.toNat % 64).toUInt16 :: Str.utf8Units t else
        match t with
        | e :: t =>
          let n := (b % 8) * 262144 + (c.toNat % 64) * 4096 + (d.toNat % 64) * 64 + e.toNat % 64
          let m := n - 0x10000
          (0xD800 + m / 1024).toUInt16 :: (0xDC00 + m % 1024).toUInt16 :: Str.utf8Units t
        | [] => []
      | [] => []
    | [] => []
termination_by structural l => l

/-- UTF-16 encoding (through the UTF-8 bytes: see `Str.utf8Units`). -/
def Str.ofString (s : String) : Str := ⟨Str.utf8Units s.toByteArray.data.toList⟩

/-- Concatenation. The kernel evaluates `a ++ b` on arrays one `push` at a time, each a walk to
the end of a list (quadratic); this appends the lists (linear). Compiled code appends the arrays.
`Str.cat_eq` (`js_simp`) states it is `++`, so symbolic runs show `++`. -/
def Str.catImpl (a b : Str) : Str := a ++ b
@[implemented_by Str.catImpl] def Str.cat (a b : Str) : Str := ⟨a.toList ++ b.toList⟩

/-- `s` repeated `k` times, linear in the kernel (see `Str.cat`). -/
def Str.repImpl (s : Str) (k : Nat) : Str := (List.replicate k s).foldl (· ++ ·) #[]
@[implemented_by Str.repImpl] def Str.rep (s : Str) (k : Nat) : Str := ⟨(List.replicate k s.toList).flatten⟩

/-- UTF-16 code units to a `String`: a well-formed surrogate pair is one character, anything
else one character per unit. Structural recursion, so the kernel can evaluate it. -/
def Str.toStringGo : List UInt16 → String → String
  | [], out => out
  | u :: tl, out =>
    match tl with
    | [] => out.push (Char.ofNat u.toNat)
    | l :: rest =>
      if 0xD800 ≤ u.toNat && u.toNat < 0xDC00 && 0xDC00 ≤ l.toNat && l.toNat < 0xE000 then
        Str.toStringGo rest (out.push (Char.ofNat (0x10000 + (u.toNat - 0xD800) * 1024 + (l.toNat - 0xDC00))))
      else Str.toStringGo (l :: rest) (out.push (Char.ofNat u.toNat))
termination_by structural l => l

def Str.toString (s : Str) : String := Str.toStringGo s.toList ""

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

/-- What a promise reaction does with the settled value. -/
inductive Handler where
  /-- `undefined` passed to `then`: the value or reason passes through to the derived promise. -/
  | none
  /-- A callable value (a translated closure, a built-in function, an import). -/
  | fn (f : Val)
  /-- Resume a suspended `async` function (see `Coro`). -/
  | coro (id : Nat)
  deriving Inhabited, Repr

inductive PState where
  | pending
  | fulfilled (v : Val)
  | rejected (v : Val)
  deriving Inhabited, Repr

/-- A `PromiseReaction` pair: what runs when the promise settles, and the derived promise its result
settles (`none` for `await` and for reactions nothing can observe). -/
structure Reaction where
  target : Option Ref
  onFul : Handler
  onRej : Handler
  deriving Inhabited, Repr

/-- Jobs of the microtask queue. -/
inductive Job where
  /-- `PromiseReactionJob`. -/
  | reaction (h : Handler) (arg : Val) (rejected : Bool) (target : Option Ref)
  /-- `PromiseResolveThenableJob`: resolve promise `p` by calling `thenable.then`; `thenFn` is
  `none` for a promise of this library (its built-in `then`). -/
  | thenable (p : Ref) (thenable : Val) (thenFn : Option Val)
  deriving Inhabited, Repr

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
  /-- A promise: its state and, while pending, its reactions in registration order. -/
  | promise (st : PState) (reactions : Array Reaction)
  /-- A built-in function object (promise resolving functions, `Promise.all` element functions, …),
  by name, with the data it closes over. -/
  | native (name : String) (data : Array Val)
  /-- A class constructor: its `[[Construct]]` function id (called with `this` = new.target), its
  captured cells, the `extends` value (`undef` for a base class), and the instance field
  initialiser (a closure called with the new instance as `this`, or `undef`). -/
  | classCtor (fid : Nat) (captured : Array Val) (parent : Val) (fields : Val)
  deriving Inhabited, Repr

/-- A non-enumerable own property: a data value (methods, `prototype`, `constructor`) or an
accessor (getter and setter, `undef` when absent). -/
inductive Slot where
  | data (v : Val)
  | accessor (get set : Val)
  deriving Inhabited, Repr

structure Obj where
  kind : Kind
  /-- Own enumerable data properties in insertion order (array elements use their index keys). -/
  props : Array (Key × Val)
  /-- `[[Prototype]]`: `none` is the built-in prototype for the object's kind (`Object.prototype`
  for plain objects, `Error.prototype` for errors, …), whose members the library implements. -/
  proto : Option Ref := none
  /-- Own non-enumerable properties: class methods, accessors, `prototype`, `constructor`. -/
  hidden : Array (Key × Slot) := #[]
  /-- Private fields and methods, by the class constructor that declares the name and its name. -/
  privs : Array (Ref × Key × Val) := #[]
  /-- Some accessor in `hidden` is enumerable (an object literal's `get`/`set`). -/
  enumAccessors : Bool := false
  /-- The enumerable accessors, each with its place among the own enumerable keys: the number of
  `props` entries before it. With `props` this gives the one insertion order of own keys. -/
  enumAt : Array (Key × Nat) := #[]
  /-- Own data properties that are not writable (`Object.defineProperty` with `writable: false`):
  assigning to one, own or inherited, is a TypeError. -/
  readOnly : Array Key := #[]
  /-- Own properties that are not configurable: deleting one is a TypeError. -/
  fixed : Array Key := #[]
  deriving Inhabited, Repr

/-- Remove the data property `k`, keeping the enumerable accessors' places. -/
def Obj.dropProp (o : Obj) (k : Key) : Obj :=
  match o.props.findIdx? (·.1 == k) with
  | none => o
  | some i =>
    { o with props := o.props.eraseIdxIfInBounds i,
             enumAt := o.enumAt.map fun (k', p) => (k', if p > i then p - 1 else p) }

/-- A canonical array index key (`"0"`, `"17"`): such keys enumerate before the others. -/
def isIndexKey (k : Key) : Bool :=
  !k.isEmpty && k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) && (k.size == 1 || k[0]!.toNat != 48)

/-- Own enumerable keys in insertion order: each data property's value (`some`), or an
enumerable accessor (`none`, read through its getter). -/
def Obj.enumKeys (o : Obj) : Array (Key × Option Val) := Id.run do
  if o.enumAt.isEmpty then return o.props.map fun (k, v) => (k, some v)
  let mut out := #[]
  for h : i in [0:o.props.size + 1] do
    for (k, p) in o.enumAt do
      if p == i then out := out.push (k, none)
    if h' : i < o.props.size then
      let (k, v) := o.props[i]
      out := out.push (k, some v)
  return out

inductive Abrupt where
  | throw (v : Val)
  | unsup (why : String)
  | fuel
  deriving Inhabited, Repr

/-- A macrotask of the event loop (`Loop.lean`): a timer (`setTimeout`, `setInterval`), an
immediate (`setImmediate`), or an event the platform shims post (`delay` 0). It runs `fn` with
`args` at virtual time `due`; ties go by `seq`. A loop with no `refd` task left is done (Node's
process would exit). -/
structure Timer where
  id : Nat
  due : Nat
  seq : Nat
  fn : Val
  args : Array Val := #[]
  /-- `setInterval`'s period. -/
  every : Option Nat := none
  refd : Bool := true
  /-- The program instance that scheduled it (`Heap.inst`). -/
  inst : Nat := 0
  /-- What `process.getActiveResourcesInfo()` lists it as while it is referenced: `Timeout`
  (`setTimeout`, `setInterval`), `Immediate`, or nothing (an event the platform posts). -/
  resource : String := ""
  deriving Inhabited, Repr

/-- The heap's objects by reference: a Braun tree (index 0 at the root, odd `i` in the left
subtree at `i / 2`, even `i > 0` in the right at `i / 2 - 1`), so a read, a write or an
allocation walks `log n` nodes. The kernel sees an `Array` as a list, where every read of the
heap walks it from the start (and appends rebuild it): that made checking a program's run by
evaluation quadratic in the objects it allocates. -/
inductive ObjTree where
  | nil
  | node (o : Obj) (l r : ObjTree)
  deriving Inhabited

def ObjTree.get? : ObjTree → Nat → Option Obj
  | .nil, _ => none
  | .node o l r, i => cond (i == 0) (some o) (cond (i % 2 == 1) (l.get? (i / 2)) (r.get? (i / 2 - 1)))

/-- `t` with object `i` replaced by `f` of it (unchanged if there is none). -/
def ObjTree.modify : ObjTree → Nat → (Obj → Obj) → ObjTree
  | .nil, _, _ => .nil
  | .node o l r, i, f => cond (i == 0) (.node (f o) l r)
      (cond (i % 2 == 1) (.node o (l.modify (i / 2) f) r) (.node o l (r.modify (i / 2 - 1) f)))

/-- `t`, which holds objects `0 … n-1`, with `x` as object `n`. -/
def ObjTree.snoc : ObjTree → Nat → Obj → ObjTree
  | .nil, _, x => .node x .nil .nil
  | .node o l r, n, x => cond (n % 2 == 1) (.node o (l.snoc (n / 2) x) r) (.node o l (r.snoc (n / 2 - 1) x))

/-- Objects `0 … size-1` in a Braun tree. -/
structure Objs where
  size : Nat := 0
  tree : ObjTree := .nil
  deriving Inhabited

def Objs.push (xs : Objs) (o : Obj) : Objs := ⟨xs.size + 1, xs.tree.snoc xs.size o⟩

/-- References of the objects `alloc` makes start here: `treeBase + i` is object `i` of
`Heap.tree`. Below it are `Heap.objs`, the objects made outside the monad (`Ext`
implementations, a replay counter at 0). Not inlined: compiled code would rebuild the literal
(past 2^32) from its digits at every heap access; as a constant it is built once. -/
@[noinline] def treeBase : Nat := 1099511627776

structure Heap where
  /-- Objects made outside the monad, by reference `0 …` (see `treeBase`). -/
  objs : Array Obj := #[]
  /-- The objects the run allocates, by reference `treeBase + i`. -/
  tree : Objs := ⟨0, .nil⟩
  /-- The microtask queue (FIFO). -/
  jobs : Array Job := #[]
  /-- The next suspended `async` function's id. -/
  nextCoro : Nat := 0
  /-- A linked program's module environments (each module's cells, imports included). -/
  modules : Array (Array Val) := #[]
  /-- Per module: 0 not evaluated, 1 evaluating, 2 evaluated (ES module evaluation). -/
  modState : Array Nat := #[]
  /-- Untranslated imports' platform names: `<specifier>#<local>` (what recordings call an import)
  ↦ `<specifier>#<imported>` (`#*` for a namespace, `#default`), when they differ. -/
  extAliases : Array (String × String) := #[]
  /-- The run's step budget: every loop iteration, call of a translated function, job and module
  evaluated takes one step; at 0 the run stops with `.fuel`. The caller sets it per run
  (`setSteps`); `loopBound` and dispatch fuel only bound the definitions structurally. -/
  steps : Nat := 2000000
  /-- The event loop's virtual clock, in milliseconds since the run started. -/
  clock : Nat := 0
  /-- Pending macrotasks. -/
  timers : Array Timer := #[]
  /-- The next timer id and ordering number. -/
  nextTimer : Nat := 1
  /-- Globals the platform shims define (`process`, `fetch`, `Date.now`), by dotted name; reads
  and calls of untranslated globals look here first. -/
  globals : Array (String × Val) := #[]
  /-- Exceptions macrotasks threw that nothing caught (Node's `uncaughtException`). -/
  uncaught : Array Val := #[]
  /-- The program-wide id of the translated function running (diagnostics). -/
  running : Nat := 0
  /-- The program instance running: 0 the program itself, `i > 0` a fresh instance of it that a
  spawned child process runs (its modules at virtual index `i * moduleCount + k`, its functions at
  `i * progSize + g`). Shared modules (the platform) keep the caller's. -/
  inst : Nat := 0
  /-- Translated calls in progress (`withCallDepth`). -/
  depth : Nat := 0
  /-- Spawned program instances a live handle keeps running (one entry per listening server):
  their unreferenced timers still fire, as a child process's do while its server listens. -/
  held : Array Nat := #[]
  /-- Program instances with a suspended `await` (one entry per parked continuation): a spawned
  program waiting on a promise is not idle. -/
  waiting : Array Nat := #[]
  /-- Spawned program instances that exit once idle, with the function that exits each. -/
  exiters : Array (Nat × Val) := #[]
  /-- Spawned program instances that die of an exception their macrotask threw (a Node process
  exits on an uncaught exception), with the function that ends each. -/
  crashers : Array (Nat × Val) := #[]
  /-- Spawned program instances that have exited: what their code still schedules never runs (a
  process that exited runs nothing more). -/
  ended : Array Nat := #[]
  /-- Spawned program instances that called `process.exit`: none of their code runs again, not
  even the rest of the turn that called it (Node stops the process at once). -/
  halted : Array Nat := #[]
  deriving Inhabited

/-- Calls into untranslated code: name, `this`, arguments ↦ result. Supplied by the caller. -/
abbrev Ext := String → Val → Array Val → Heap → Except Abrupt Val × Heap

/-- A suspended `async` function: what runs when the promise it awaits settles (`.ok` value or
`.error` reason). The heap refers to it by `id` (`Handler.coro`).

Continuations cannot live in the heap (they take the heap as input), so they travel in the
monad's output instead: `JS` is a writer of parked coroutines, which `runJobs` collects. The
resume type is `JS Unit` unfolded. -/
inductive Coro where
  | mk (id : Nat) (resume : Except Val Val → Ext → Heap → (Except Abrupt Unit × Heap) × Array Coro)

/-- The output side of `JS`: a value and the coroutines parked while computing it. -/
def LogM (α : Type) : Type := α × Array Coro

instance : Monad LogM where
  pure a := (a, #[])
  bind m f :=
    let (a, l1) := m
    let (b, l2) := f a
    (b, if l1.isEmpty then l2 else if l2.isEmpty then l1 else l1 ++ l2)

instance : MonadFinally LogM where
  tryFinally' m f :=
    let (a, l1) := m
    let (b, l2) := f (some a)
    ((a, b), l1 ++ l2)

/-- Exceptions sit above the state, so heap changes made before a `throw` survive a `catch`, as in
JavaScript; the coroutine log sits below both, so nothing parked is lost to a `throw`. -/
def JS (α : Type) : Type := ReaderT Ext (ExceptT Abrupt (StateT Heap LogM)) α

instance : Monad JS := inferInstanceAs (Monad (ReaderT Ext (ExceptT Abrupt (StateT Heap LogM))))
instance : MonadExceptOf Abrupt JS :=
  inferInstanceAs (MonadExceptOf Abrupt (ReaderT Ext (ExceptT Abrupt (StateT Heap LogM))))
instance : MonadStateOf Heap JS :=
  inferInstanceAs (MonadStateOf Heap (ReaderT Ext (ExceptT Abrupt (StateT Heap LogM))))
instance : MonadReaderOf Ext JS :=
  inferInstanceAs (MonadReaderOf Ext (ReaderT Ext (ExceptT Abrupt (StateT Heap LogM))))
instance : MonadFinally JS :=
  inferInstanceAs (MonadFinally (ReaderT Ext (ExceptT Abrupt (StateT Heap LogM))))
instance : Inhabited (JS α) := ⟨fun _ h => ((.error default, h), #[])⟩

/-- Run on an `Ext`, as `ExceptT Abrupt (StateM Heap)`: coroutines still parked at the end are
dropped (`JsLean.runJobs` is the run that resumes them). -/
def JS.run (m : JS α) (ext : Ext) : ExceptT Abrupt (StateM Heap) α := fun h => (m ext h).1

/-- Park a suspended `async` function; returns its id. -/
def park (resume : Except Val Val → JS Unit) : JS Nat := fun _ h =>
  let id := h.nextCoro
  ((.ok id, { h with nextCoro := id + 1 }), #[Coro.mk id resume])

/-- Run `m`, taking the coroutines it parks out of the log. -/
def capture (m : JS α) : JS (Except Abrupt α × Array Coro) := fun e h =>
  let ((r, h'), log) := m e h
  ((.ok (r, log), h'), #[])

def Coro.id : Coro → Nat | .mk id _ => id
def Coro.resume : Coro → Except Val Val → JS Unit | .mk _ k => k

def unsup {α} (why : String) : JS α := throw (.unsup why)

/-- What unwinds a spawned instance that called `process.exit`: not a JavaScript throw, so its
`catch` clauses pass it (its `finally` blocks still run: a gap), up to the step of the event loop
that ran it, which ends there (`haltable`). -/
def haltMark : String := "process.exit: the program stops here"

/-- Whether `e` is the unwinding of `process.exit`. -/
def isHalt : Abrupt → Bool
  | .unsup why => why == haltMark
  | _ => false

/-- Unwind if instance `i` has halted (code of it about to run again). -/
def checkHalted (i : Nat) : JS Unit := do
  if i > 0 && (← get).halted.contains i then throw (.unsup haltMark)

/-- Run a step of the event loop (a macrotask, a job, a spawned program's start). If it is
unwound by `process.exit` (`haltMark`), it ends there: `otherwise` of the instance that halted,
run in the instance the step started in. -/
def haltable {α} (m : JS α) (otherwise : Nat → JS α) : JS α := do
  let inst := (← get).inst
  try m catch
    | .unsup why =>
      if why != haltMark then throw (.unsup why)
      let halted := (← get).inst
      modify fun h => { h with inst }
      otherwise halted
    | other => throw other

def alloc (o : Obj) : JS Ref := do
  let h ← get
  set { h with tree := h.tree.push o }
  return treeBase + h.tree.size

/-- The object at reference `a`. -/
def Heap.get? (h : Heap) (a : Ref) : Option Obj :=
  cond (Nat.blt a treeBase) h.objs[a]? (h.tree.tree.get? (a - treeBase))

/-- How many objects the heap holds (a bound on prototype chains). -/
def Heap.count (h : Heap) : Nat := h.objs.size + h.tree.size

def load (a : Ref) : JS Obj := do
  match (← get).get? a with
  | some o => return o
  | none => unsup "dangling reference"

def store (a : Ref) (o : Obj) : JS Unit :=
  modify fun h => cond (Nat.blt a treeBase) { h with objs := h.objs.set! a o }
    { h with tree := ⟨h.tree.size, h.tree.tree.modify (a - treeBase) fun _ => o⟩ }

/-- Update object `a` in place (`Array.modify` takes it out of the heap first, so a property
array the update grows is not copied). -/
def modifyObj (a : Ref) (f : Obj → Obj) : JS Unit :=
  modify fun h => cond (Nat.blt a treeBase) { h with objs := h.objs.modify a f }
    { h with tree := ⟨h.tree.size, h.tree.tree.modify (a - treeBase) f⟩ }

/-! ## Cells: variables captured by closures -/

/-- Take one step of the run's budget (`Heap.steps`); `.fuel` when it is spent. -/
def tick : JS Unit := do
  let h ← get
  match h.steps with
  | 0 => throw .fuel
  | n + 1 => set { h with steps := n }

/-- Program-wide ids of the translated functions called in this process, in call order: how the
theorem screen learns which functions a run reaches. Not part of any run's meaning. -/
initialize callTrace : IO.Ref (Array Nat) ← IO.mkRef #[]

unsafe def traceCallImpl (gfid : Nat) : JS Unit := do
  let n := unsafeBaseIO (callTrace.modifyGet fun a => (a.size, a.push gfid))
  if n == 0xFFFFFFFFFFFFFFFF then throw .fuel

/-- A call of translated function `gfid` (linked programs' dispatch): nothing, to the run; the
compiled code records it in `callTrace`. -/
@[implemented_by traceCallImpl]
def traceCall (_gfid : Nat) : JS Unit := pure ()

/-- Set the run's step budget (before a call, a module's evaluation, …). -/
def setSteps (n : Nat) : JS Unit := modify fun h => { h with steps := n }

def cellNew (v : Val) : JS Val := return .ref (← alloc { kind := .cell, props := #[(#[], v)] })

/-- A cell before its `let`/`const`/`class` declaration has run (the temporal dead zone). -/
def cellNewTDZ : JS Val := return .ref (← alloc { kind := .cell, props := #[] })

def cellGet : Val → JS Val
  | .ref a => do
    match (← load a).props[0]? with
    | some (_, v) => return v
    | none =>
      let e ← alloc { kind := .error (Str.ofString "ReferenceError"),
                      props := #[(Str.ofString "message", .str (Str.ofString "Cannot access a binding before initialization"))] }
      throw (.throw (.ref e))
  | _ => unsup "cell"

def cellSet : Val → Val → JS Unit
  | .ref a, v => do let o ← load a; store a { o with props := #[(#[], v)] }
  | _, _ => unsup "cell"

/-! ## Conversions -/

def maxSafe : Float := 9007199254740992.0

/-- `Number::toString` (exact: `JsLean.Node.numberToString`, with a fast path for integers). -/
def numToStrS (f : Float) : Str :=
  if f.floorK == f && f.abs < maxSafe && f != 0 then
    let n : Int := if f < 0 then -((-f).toUInt64.toNat : Int) else (f.toUInt64.toNat : Int)
    Str.ofString (toString n)
  else Str.ofString (JsLean.Node.numberToString f)

/-- Never an error; `.ok` outside the branch, so a run steps past it without deciding the branch
(`Float.floor` is opaque to the kernel). -/
def numToStr (f : Float) : Except Abrupt Str := .ok (numToStrS f)

def toStr : Val → JS Str
  | .undef => return Str.ofString "undefined"
  | .null => return Str.ofString "null"
  | .bool b => return Str.ofString (if b then "true" else "false")
  | .num f => match numToStr f with | .ok s => pure s | .error e => throw e
  | .str s => return s
  | .ref a => do
    -- A regular expression reads as its literal (`/src/flags`).
    let o ← load a
    match o.kind with
    | .regex src fl => return Str.ofString s!"/{src}/{fl}"
    | .native "host:BigInt" #[.str d] => return d
    -- An error: `Error.prototype.toString` over its own `name` and `message`.
    | .error n =>
      let own (k : String) : Option Val := (o.props.find? (·.1 == Str.ofString k)).map (·.2)
      let name ← match own "name" with
        | none => pure n
        | some (.str s) => pure s
        | some _ => unsup "ToString of an error with a name that is not a string"
      let msg ← match own "message" with
        | none => pure #[]
        | some (.str s) => pure s
        | some _ => unsup "ToString of an error with a message that is not a string"
      if name.size == 0 then return msg
      if msg.size == 0 then return name
      return name ++ Str.ofString ": " ++ msg
    -- An array of primitives: `Array.prototype.toString`, its elements joined with `,`
    -- (`undefined` and `null` as empty), unless the array has its own `toString` or `join`.
    | .array =>
      if o.hidden.any (·.1 == Str.ofString "length") then unsup "ToString of an array with holes"
      let mut out : Str := #[]
      let mut first := true
      for (k, v) in o.props do
        if !k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) then
          if k == Str.ofString "toString" || k == Str.ofString "join" then
            unsup "ToString of an array with its own toString or join"
          continue
        let s ← match v with
          | .undef | .null => pure #[]
          | .bool b => pure (Str.ofString (if b then "true" else "false"))
          | .num f => match numToStr f with | .ok s => pure s | .error e => throw e
          | .str s => pure s
          | _ => unsup "ToString of an array of objects"
        out := (if first then out else out ++ Str.ofString ",") ++ s
        first := false
      return out
    | _ => unsup "ToString of an object"
  | .ext _ => unsup "ToString of an import"

def isWs (u : UInt16) : Bool :=
  let n := u.toNat
  n == 9 || n == 10 || n == 11 || n == 12 || n == 13 || n == 32 || n == 0xA0 || n == 0x1680 ||
  (0x2000 ≤ n && n ≤ 0x200A) || n == 0x2028 || n == 0x2029 || n == 0x202F || n == 0x205F ||
  n == 0x3000 || n == 0xFEFF

def Str.trim (s : Str) : Str :=
  let l := s.toList.dropWhile isWs
  (l.reverse.dropWhile isWs).reverse.toArray

/-! ## StringToNumber (decimal, `0x`/`0o`/`0b`, `Infinity`; correctly rounded) -/

def isDecDigit (c : Nat) : Bool := 48 ≤ c && c ≤ 57

/-- Digit value in radix 36, or none. -/
def digitVal (c : Nat) : Option Nat :=
  if 48 ≤ c && c ≤ 57 then some (c - 48)
  else if 97 ≤ c && c ≤ 122 then some (c - 87)
  else if 65 ≤ c && c ≤ 90 then some (c - 55)
  else none

/-- StrWhiteSpaceChar: WhiteSpace and LineTerminator. -/
def isStrWs (c : Nat) : Bool := isWs c.toUInt16

/-- The longest `StrUnsignedDecimalLiteral` prefix of `cs` from `i`: `(value, end)`, or none. -/
def decimalPrefix (cs : Array Nat) (i : Nat) : Option (Float × Nat) := Id.run do
  let inf := "Infinity".toList.map (·.toNat)
  if (cs.extract i (i + 8)).toList == inf then return some (1.0 / 0.0, i + 8)
  let mut j := i
  let mut s := 0
  let mut nd := 0
  let mut exp : Int := 0
  for _ in [0:cs.size + 1] do
    if h : j < cs.size then
      if isDecDigit cs[j] then s := s * 10 + (cs[j] - 48); nd := nd + 1; j := j + 1 else break
    else break
  let mut nf := 0
  if cs[j]? == some 46 then
    let mut k := j + 1
    for _ in [0:cs.size + 1] do
      if h : k < cs.size then
        if isDecDigit cs[k] then s := s * 10 + (cs[k] - 48); nf := nf + 1; k := k + 1 else break
      else break
    if nd + nf > 0 then j := k; exp := -(nf : Int)
  if nd + nf == 0 then return none
  if cs[j]? == some 101 || cs[j]? == some 69 then
    let mut k := j + 1
    let mut neg := false
    if cs[k]? == some 43 then k := k + 1
    else if cs[k]? == some 45 then neg := true; k := k + 1
    let st := k
    let mut ev := 0
    for _ in [0:cs.size + 1] do
      if h : k < cs.size then
        if isDecDigit cs[k] then ev := min (ev * 10 + (cs[k] - 48)) 100000000; k := k + 1 else break
      else break
    if k > st then
      j := k
      exp := exp + (if neg then -(ev : Int) else ev)
  return some (Node.decToFloat s exp, j)

def strCodes (s : Str) : Array Nat := s.map (·.toNat)

/-- Integer digits in a power-of-two or decimal radix, exactly rounded. -/
def exactInt (ds : Array Nat) (radix : Nat) : Float :=
  let v := ds.foldl (fun a d => a * radix + d) 0
  Node.ratToFloat v 1

/-- StringToNumber (ECMA-262 7.1.4.1.1): decimal, `0x`/`0o`/`0b`, `Infinity`, empty. -/
def stringToNumber (s : Str) : Float := Id.run do
  let cs := strCodes s
  let mut a := 0
  let mut b := cs.size
  for _ in [0:cs.size + 1] do
    if !(a < b && isStrWs cs[a]!) then break
    a := a + 1
  for _ in [0:cs.size + 1] do
    if !(b > a && isStrWs cs[b - 1]!) then break
    b := b - 1
  let t := cs.extract a b
  if t.isEmpty then return 0
  if t.size > 2 && t[0]! == 48 then
    let rdx := match t[1]! with | 120 | 88 => 16 | 111 | 79 => 8 | 98 | 66 => 2 | _ => 0
    if rdx != 0 then
      let ds := (t.extract 2 t.size).filterMap fun c => (digitVal c).filter (· < rdx)
      if ds.size != t.size - 2 then return 0.0 / 0.0
      return exactInt ds rdx
  let mut i := 0
  let mut neg := false
  if t[0]! == 43 then i := 1
  else if t[0]! == 45 then neg := true; i := 1
  match decimalPrefix t i with
  | some (v, e) => if e == t.size then return (if neg then -v else v) else return 0.0 / 0.0
  | none => return 0.0 / 0.0

/-- StringToNumber. Decimal integers of up to 15 digits take a structural path (theorems over
translated code reduce it in the kernel); the rest are parsed by `stringToNumber`. -/
def strToNum (s : Str) : Except Abrupt Float :=
  let t := (Str.trim s).toList.map (·.toNat)
  if t.isEmpty then .ok 0 else
  let (neg, body) := match t with
    | 45 :: r => (true, r) | 43 :: r => (false, r) | r => (false, r)
  if !body.isEmpty && body.all (fun c => 48 ≤ c && c ≤ 57) && body.length ≤ 15 then
    let v := (body.foldl (fun a c => a * 10 + (c - 48)) 0).toFloat
    .ok (if neg then -v else v)
  else .ok (stringToNumber s)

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

/-- An object of the platform models (`JsLean.Node`): a `URL`, a `Buffer`, … (`Kind.native
"host:<Class>"`). It is an object, not a function; only `JsLean.Platform` reads or calls it. -/
def Kind.isHost : Kind → Bool
  | .native n _ => n.startsWith "host:"
  | _ => false

def typeOf : Val → JS Val
  | .undef => return .str (Str.ofString "undefined")
  | .null => return .str (Str.ofString "object")
  | .bool _ => return .str (Str.ofString "boolean")
  | .num _ => return .str (Str.ofString "number")
  | .str _ => return .str (Str.ofString "string")
  | .ref a => do match (← load a).kind with
    | .native n _ => return .str (Str.ofString (if n == "host:BigInt" then "bigint"
        else if n.startsWith "host:" then "object" else "function"))
    | .closure .. | .classCtor .. => return .str (Str.ofString "function")
    | _ => return .str (Str.ofString "object")
  | .ext _ => unsup "typeof an import"

/-! ## Operators -/

/-- A bigint's digits (`bigintLit`). Not a pattern on the literal kind: Lean cannot generate
equation lemmas for that match, and proofs step `strictEq` by its equations. -/
def bigintDigits? : Kind → Option Str
  | .native n d => if n == "host:BigInt" && d.size == 1 then (match d[0]! with | .str x => some x | _ => none) else none
  | _ => none

def strictEq : Val → Val → JS Bool
  | .undef, .undef | .null, .null => return true
  | .bool a, .bool b => return a == b
  | .num a, .num b => return a == b
  | .str a, .str b => return a == b
  | .ref a, .ref b => do
    if a == b then return true
    -- bigints (`bigintLit`) are values: equal digits are the same bigint
    match bigintDigits? (← load a).kind, bigintDigits? (← load b).kind with
    | some x, some y => return x == y
    | _, _ => return false
  | .ext a, .ext b => if a == b then return true else unsup s!"identity of imports {a} and {b}"
  | .ext n, _ | _, .ext n => unsup s!"identity of an import ({n})"
  | _, _ => return false

/-- `==`, for the cases code uses: `x == null` and same-type comparisons. -/
def looseEq (a b : Val) : JS Bool :=
  match a, b with
  | .undef, .null | .null, .undef | .undef, .undef | .null, .null => return true
  | .undef, _ | .null, _ | _, .undef | _, .null => return false
  | .num _, .num _ | .str _, .str _ | .bool _, .bool _ | .ref _, .ref _ => strictEq a b
  | _, _ => unsup "== across types"

def isPrimStr : Val → Bool | .str _ => true | _ => false

/-! ### BigInt: exact integers, held as their decimal digits -/

/-- A bigint's value; `none` for anything else. -/
def bigOf? (v : Val) : JS (Option Int) := do
  match v with
  | .ref a =>
    match (← load a).kind with
    | .native "host:BigInt" #[.str d] => return d.toString.toInt?
    | _ => return none
  | _ => return none

def newBig (i : Int) : JS Val :=
  return .ref (← alloc { kind := .native "host:BigInt" #[.str (Str.ofString (toString i))], props := #[] })

/-- A binary operator on two bigints (`some`); `none` when neither operand is a bigint. A
bigint with another type (a TypeError in JavaScript) is outside the model. -/
def bigOp (op : Int → Int → JS Int) (a b : Val) : JS (Option Val) := do
  match a, b with
  | .ref _, _ | _, .ref _ =>
    match ← bigOf? a, ← bigOf? b with
    | some x, some y => return some (← newBig (← op x y))
    | some _, none | none, some _ => unsup "BigInt mixed with another type"
    | none, none => return none
  | _, _ => return none

def add (a b : Val) : JS Val := do
  match a, b with
  | .ref _, _ | _, .ref _ =>
    if let some r ← bigOp (fun x y => pure (x + y)) a b then return r
    unsup "+ on an object"
  | _, _ =>
  if isPrimStr a || isPrimStr b then return .str (Str.cat (← toStr a) (← toStr b))
  else return .num ((← toNum a) + (← toNum b))

def arith (op : Float → Float → Float) (a b : Val) : JS Val := do
  return .num (op (← toNum a) (← toNum b))

def jsMod (x y : Float) : Float :=
  if y == 0 || x.isNaN || y.isNaN || x.isInf then 0.0 / 0.0
  else if y.isInf then x
  else x - y * (if x / y < 0 then (x / y).ceilK else (x / y).floorK)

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
  | .ref _, .ref _ =>
    match ← bigOf? a, ← bigOf? b with
    | some x, some y => return some (x < y)
    | _, _ => unsup "comparison of objects"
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

/-- `new Array(n)` before it is filled: an array of `n` holes, kept as no elements and a hidden
`length`. Only `length`, reads (`undefined`) and `fill` apply to it; anything else that would
tell holes from `undefined` is not modelled. -/
def hasHoles (o : Obj) : Bool := o.kind matches .array && o.hidden.any (·.1 == Str.ofString "length")

def arrayElems (o : Obj) : Array Val := o.props.filterMap fun (k, v) =>
  if k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) then some v else none

def strLen (s : Str) : Val := .num s.size.toFloat

/-- Members of `String.prototype` (read as values they are outside the model). -/
def stringProtoNames : List String :=
  ["length", "at", "charAt", "charCodeAt", "codePointAt", "concat", "endsWith", "includes", "indexOf",
   "lastIndexOf", "localeCompare", "match", "matchAll", "normalize", "padEnd", "padStart", "repeat",
   "replace", "replaceAll", "search", "slice", "split", "startsWith", "substring", "substr",
   "toLocaleLowerCase", "toLocaleUpperCase", "toLowerCase", "toUpperCase", "toWellFormed",
   "isWellFormed", "trim", "trimStart", "trimEnd", "trimLeft", "trimRight", "anchor", "big", "blink",
   "bold", "fixed", "fontcolor", "fontsize", "italics", "link", "small", "strike", "sub", "sup"]

/-- Members of `Number.prototype` and `Boolean.prototype`. -/
def numberProtoNames : List String :=
  ["toExponential", "toFixed", "toPrecision"]

/-- `Array.prototype` methods that may be read off an array as values (`[].slice.call(x)`). -/
def arrayMethodNames : List String :=
  ["slice", "map", "filter", "forEach", "join", "indexOf", "includes", "concat", "some", "every",
   "reduce", "find", "findIndex", "push", "pop", "shift", "unshift", "splice", "reverse", "sort"]

/-- Methods of `Set.prototype` and `Map.prototype` (`size` is an accessor, read elsewhere). -/
def setMapMethodNames : List String :=
  ["has", "get", "set", "add", "delete", "clear", "forEach", "keys", "values", "entries"]

/-- Every member of `Array.prototype` (those not in `arrayMethodNames` are outside the model as values). -/
def arrayProtoNames : List String :=
  ["at", "concat", "copyWithin", "entries", "every", "fill", "filter", "find", "findIndex", "findLast",
   "findLastIndex", "flat", "flatMap", "forEach", "includes", "indexOf", "join", "keys", "lastIndexOf",
   "map", "pop", "push", "reduce", "reduceRight", "reverse", "shift", "slice", "some", "sort", "splice",
   "toReversed", "toSorted", "toSpliced", "unshift", "values", "with"]

/-- Members of `Function.prototype`, which the library does not implement. -/
def fnProtoNames : List String := ["call", "apply", "bind", "name", "length", "toString", "caller", "arguments"]

/-- An own property: enumerable data first, then non-enumerable slots. -/
def ownSlot (o : Obj) (k : Key) : Option Slot :=
  match o.props.find? (·.1 == k) with
  | some (_, x) => some (.data x)
  | none => (o.hidden.find? (·.1 == k)).map (·.2)

/-- `k` along the prototype chain from object `a` (own first). The chain is acyclic by
construction; the bound only keeps the definition total. -/
def lookupSlot (a : Ref) (k : Key) : JS (Option Slot) := do
  let mut cur := a
  for _ in [0:(← get).count + 1] do
    let o ← load cur
    if let some s := ownSlot o k then return some s
    match o.proto with
    | some p => cur := p
    | none => return none
  return none

/-- Throw a `TypeError` with this message (as `typeError`, which comes later). -/
def throwTypeError {α} (msg : String) : JS α := do
  let o : Obj := { kind := .error (Str.ofString "TypeError"),
                   props := #[(Str.ofString "message", .str (Str.ofString msg))] }
  throw (.throw (.ref (← alloc o)))

/-- Whether the object along the chain from `p` that owns `k` holds it read-only. -/
def inheritedReadOnly (p : Option Ref) (k : Key) : JS Bool := do
  let mut cur := p
  for _ in [0:(← get).count + 1] do
    match cur with
    | none => return false
    | some a =>
      let o ← load a
      if (ownSlot o k).isSome then return o.readOnly.contains k
      cur := o.proto
  return false

/-- The name of an error's opaque `stack` value (`.ext`, then the error's reference): equal to
itself, a string to `typeof`, anything else outside. -/
def opaqueStackPrefix : String := "opaque:stack#"

/-- `[[Get]]` with the getter call supplied (`getProp` has none; `getPropD` calls it). -/
def getPropWith (callGetter : Val → Val → JS Val) (v : Val) (k : Key) : JS Val := do
  match v with
  | .str s =>
    if k == Str.ofString "length" then return strLen s
    if let .ok f := strToNum k then
      if f.floorK == f && f ≥ 0 && f < s.size.toFloat && numToStrS f == k then return .str #[s[f.toUInt64.toNat]!]
    -- `String.prototype`'s members as values are not modelled; any other name is absent.
    if stringProtoNames.contains k.toString || protoNames.contains k.toString then unsup s!"string property {k.toString}"
    if k == Str.ofString "@@Symbol.iterator" then unsup "a string's [Symbol.iterator]"
    return .undef
  | .num _ | .bool _ =>
    if numberProtoNames.contains k.toString || protoNames.contains k.toString then unsup s!"property {k.toString} of a primitive"
    return .undef
  | .ref a =>
    match ← lookupSlot a k with
    | some (.data x) => return x
    | some (.accessor g _) => if g matches .undef then return .undef else callGetter g v
    | none =>
      let o ← load a
      if k == Str.ofString "length" then
        match o.kind with
        | .array => return .num (arrayElems o).size.toFloat
        | _ => pure ()
      if protoNames.contains k.toString then unsup s!"prototype property {k.toString}"
      -- A built-in iterable's `[Symbol.iterator]` method is not modelled as a value.
      if k == Str.ofString "@@Symbol.iterator" then
        match o.kind with
        | .array | .set _ | .map _ | .native .. => unsup "a built-in [Symbol.iterator]"
        | _ => pure ()
      match o.kind with
      | .plain => return .undef
      | .array =>
        if k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) then return .undef
        -- `[].slice` read as a value: the prototype method, called later with its own `this`.
        else if arrayMethodNames.contains k.toString then return .ext ("global:Array.prototype." ++ k.toString)
        -- A canonical numeric key that is not an index (`xs[-1]`, `xs[1.5]`): no such property.
        else if (match strToNum k with | .ok f => numToStrS f == k | .error _ => false) then return .undef
        else if arrayProtoNames.contains k.toString then unsup s!"array property {k.toString}"
        -- Not a member of `Array.prototype` (`xs.then`): absent.
        else return .undef
      | .error n =>
        if k == Str.ofString "message" then return .str #[]
        else if k == Str.ofString "name" then return .str n
        -- V8's `stack`: a string whose text is not modelled, so an opaque value equal to this
        -- error's stack only (`opaqueStackPrefix`); its text read any way is outside the model.
        else if k == Str.ofString "stack" then return .ext s!"{opaqueStackPrefix}{a}"
        -- `Error.prototype`'s methods are not modelled; any other missing property (`code`,
        -- `cause`) is absent.
        else if ["toString", "constructor"].contains k.toString then unsup s!"error property {k.toString}"
        else return .undef
      | .native n _ =>
        if n.startsWith "host:" then unsup s!"property {k.toString} of a platform object"
        -- An iterator is not a function: it has no `length` or `name`.
        else if n == "iter" || n == "iterResult" || n == "iterDone" || n == "forAwaitSync" then return .undef
        else if fnProtoNames.contains k.toString || k == Str.ofString "prototype" then unsup s!"function property {k.toString}"
        else return .undef
      | .closure .. =>
        if fnProtoNames.contains k.toString || k == Str.ofString "prototype" then unsup s!"function property {k.toString}"
        else return .undef
      | .classCtor _ _ parent _ =>
        if fnProtoNames.contains k.toString then unsup s!"function property {k.toString}" else
        match parent with
        | .ext n => return .ext (n ++ "." ++ k.toString)
        | _ => return .undef
      | .promise .. =>
        if ["then", "catch", "finally"].contains k.toString then return .ext ("global:Promise.prototype." ++ k.toString)
        else if protoNames.contains k.toString then unsup s!"property {k.toString} of a promise"
        else return .undef
      -- A method read as a value (`typeof set.has`): the prototype's function.
      | .set .. =>
        if setMapMethodNames.contains k.toString then return .ext ("global:Set.prototype." ++ k.toString)
        else if protoNames.contains k.toString then unsup s!"property {k.toString} of a set"
        else return .undef
      | .map .. =>
        if setMapMethodNames.contains k.toString then return .ext ("global:Map.prototype." ++ k.toString)
        else if protoNames.contains k.toString then unsup s!"property {k.toString} of a map"
        else return .undef
      | _ => unsup s!"property {k.toString} of a built-in object"
  | .undef | .null => throw (.throw (.str (Str.ofString "TypeError")))
  | .ext n =>
    if n.startsWith opaqueStackPrefix then unsup s!"property {k.toString} of an error's stack"
    return .ext (n ++ "." ++ k.toString)

def getProp (v : Val) (k : Key) : JS Val := getPropWith (fun _ _ => unsup "a getter called without dispatch") v k

def getV (v k : Val) : JS Val := do getProp v (← toKey k)

/-- `[[Set]]` with the setter call supplied: own data is overwritten, an accessor on the chain
calls its setter, anything else adds an own enumerable property. -/
def putPropWith (callSetter : Val → Val → Val → JS Unit) (v : Val) (k : Key) (x : Val) : JS Unit := do
  match v with
  | .ref a =>
    let o ← load a
    if o.kind.isHost then unsup s!"writing {k.toString} of a platform object"
    if hasHoles o then unsup "writing into an array with holes"
    if o.readOnly.contains k then throwTypeError s!"Cannot assign to read only property '{k.toString}' of object"
    -- an array's `length`: shrinking drops the elements past it (growing it makes holes)
    if o.kind matches .array && k == Str.ofString "length" then
      let .num n := x | unsup "an array length that is not a number"
      if n.isNaN || n < 0 || n.floorK != n || n ≥ 4294967296 then
        unsup "an invalid array length (a RangeError)"
      let size := (arrayElems o).size
      let n := n.toUInt64.toNat
      if n > size then unsup "growing an array's length (holes)"
      let isIndex (k : Key) := k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57)
      let kept := o.props.filter fun (k, _) => !isIndex k || (k.toString.toNat?.getD 0) < n
      store a { o with props := kept }
      return
    match o.props.findIdx? (·.1 == k) with
    | some i => modifyObj a fun o => { o with props := o.props.set! i (k, x) }
    | none =>
    match o.hidden.findIdx? (·.1 == k) with
    | some i =>
      match o.hidden[i]!.2 with
      | .data _ => store a { o with hidden := o.hidden.set! i (k, .data x) }
      | .accessor _ s => if s matches .undef then throw (.throw (.str (Str.ofString "TypeError"))) else callSetter s v x
    | none =>
      let inherited ← match o.proto with
        | some p => lookupSlot p k
        | none => pure none
      match inherited with
      | some (.accessor _ s) => if s matches .undef then throw (.throw (.str (Str.ofString "TypeError"))) else callSetter s v x
      | some (.data _) =>
        if ← inheritedReadOnly o.proto k then
          throwTypeError s!"Cannot assign to read only property '{k.toString}' of object"
        if k.toString == "__proto__" then unsup "setting __proto__"
        modifyObj a fun o => { o with props := o.props.push (k, x) }
      | _ =>
        if k.toString == "__proto__" then unsup "setting __proto__"
        modifyObj a fun o => { o with props := o.props.push (k, x) }
  | .undef | .null => throw (.throw (.str (Str.ofString "TypeError")))
  -- `Set.prototype.add = f` (a test's mock): calls of `set.add` call `f` until the built-in is
  -- put back.
  | .ext n =>
    if (n == "global:Set.prototype" || n == "global:Map.prototype") && setMapMethodNames.contains k.toString then
      let name := (n.drop 7).toString ++ "." ++ k.toString
      modify fun h =>
        let gs := h.globals.filter (·.1 != name)
        { h with globals := if (match x with | .ext e => e == "global:" ++ name | _ => false) then gs else gs.push (name, x) }
    -- `globalThis.fetch = f` (a test's mock): the global `fetch` is `f` from now on; `undefined`
    -- removes the definition (the platform's own global, if any, is read again)
    else if n == "global:globalThis" || n == "global:global" then
      let name := k.toString
      modify fun h =>
        let gs := h.globals.filter (·.1 != name)
        { h with globals := if x matches .undef then gs else gs.push (name, x) }
    else unsup "setting a property of a primitive"
  | _ => unsup "setting a property of a primitive"

def putProp (v : Val) (k : Key) (x : Val) : JS Unit := putPropWith (fun _ _ _ => unsup "a setter called without dispatch") v k x

/-- `k: x` in an object literal (CreateDataProperty): over an own accessor of the same name (an
earlier `get k()`), a data property in its place. -/
def putV (v k x : Val) : JS Unit := do
  let key ← toKey k
  if let .ref a := v then
    let o ← load a
    if let some i := o.hidden.findIdx? (·.1 == key) then
      -- in the accessor's place: after the accessors before it at the same position
      let p := match o.enumAt.findIdx? (·.1 == key) with
        | some j => some (j, o.enumAt[j]!.2)
        | none => none
      let hidden := o.hidden.eraseIdxIfInBounds i
      match p with
      | some (j, pos) =>
        let enumAt := (o.enumAt.mapIdx fun j' (k', q) =>
          (k', if q > pos || (q == pos && j' > j) then q + 1 else q)).eraseIdxIfInBounds j
        store a { o with hidden, enumAt, enumAccessors := !enumAt.isEmpty,
                         props := o.props.insertIdxIfInBounds pos (key, x) }
      | none => store a { o with hidden, props := o.props.push (key, x) }
      return
  putProp v key x

/-! ## Errors and throw -/

def newError (name : String) (msg : Val) : JS Val := do
  let m ← match msg with | .undef => pure #[] | v => toStr v
  return .ref (← alloc { kind := .error (Str.ofString name), props := #[(Str.ofString "message", .str m)] })

def throwVal {α} (v : Val) : JS α := throw (.throw v)

/-- Nested calls the model runs before Node's stack overflow. Node's limit depends on its frames'
sizes: at its default stack it overflows after about 6,000 to 10,350 nested calls, so beyond
10,400 every program has overflowed it, and the model throws the same `RangeError` there. A
program that overflows Node's stack at a smaller depth is not modelled. -/
def maxCallDepth : Nat := 10400

/-- A translated call, one level deeper. -/
def withCallDepth (m : JS Val) : JS Val := do
  let d := (← get).depth
  if d ≥ maxCallDepth then
    throwVal (← newError "RangeError" (.str (Str.ofString "Maximum call stack size exceeded")))
  modify fun h => { h with depth := d + 1 }
  tryCatch (do
    let r ← m
    modify fun h => { h with depth := d }
    pure r) fun e => do
    modify fun h => { h with depth := d }
    throw e

/-! ## Promises: state, reactions, the job queue (ECMA-262 §27.2) -/

def enqueue (j : Job) : JS Unit := modify fun h => { h with jobs := h.jobs.push j }

def newPromise : JS Ref := alloc { kind := .promise .pending #[], props := #[] }

def isPromise (a : Ref) : JS Bool := do return (← load a).kind matches .promise ..

/-- FulfillPromise / RejectPromise: settle a pending promise and queue its reactions in order. -/
def settle (p : Ref) (st : PState) : JS Unit := do
  let o ← load p
  match o.kind with
  | .promise .pending rs =>
    store p { o with kind := .promise st #[] }
    for r in rs do
      match st with
      | .fulfilled v => enqueue (.reaction r.onFul v false r.target)
      | .rejected v => enqueue (.reaction r.onRej v true r.target)
      | .pending => pure ()
  | .promise .. => pure ()
  | _ => unsup "settling a non-promise"

def rejectPromise (p : Ref) (v : Val) : JS Unit := settle p (.rejected v)

/-- Whether `v` can be called (an import is taken to be a function). -/
def isCallable : Val → JS Bool
  | .ref a => do return match (← load a).kind with
    | .native n _ => !n.startsWith "host:"
    | .closure .. | .classCtor .. => true
    | _ => false
  | .ext _ => return true
  | _ => return false

/-- The steps of a promise resolve function after its already-resolved check. -/
def resolvePromise (p : Ref) (x : Val) : JS Unit := do
  match x with
  | .ref a =>
    if a == p then
      rejectPromise p (← newError "TypeError" (.str (Str.ofString "Chaining cycle detected for promise")))
      return
    let o ← load a
    let own := (ownSlot o (Str.ofString "then")).isSome
    if (o.kind matches .promise ..) && !own && o.proto.isNone then
      enqueue (.thenable p x none)
      return
    -- No built-in prototype of the model (Object, Array, Map, Set, Error, Function, RegExp)
    -- has `then`, so only an own or inherited translated member makes a thenable.
    match ← lookupSlot a (Str.ofString "then") with
    | none => settle p (.fulfilled x)
    | some (.data thn) => if ← isCallable thn then enqueue (.thenable p x (some thn)) else settle p (.fulfilled x)
    | some (.accessor ..) => unsup "a `then` getter on a resolution value"
  | .ext _ => unsup "resolving a promise with an import value (thenable or not is unknown)"
  | _ => settle p (.fulfilled x)

/-- PerformPromiseThen. -/
def performThen (p : Ref) (onF onR : Handler) (target : Option Ref) : JS Unit := do
  let o ← load p
  match o.kind with
  | .promise .pending rs => store p { o with kind := .promise .pending (rs.push ⟨target, onF, onR⟩) }
  | .promise (.fulfilled v) _ => enqueue (.reaction onF v false target)
  | .promise (.rejected v) _ => enqueue (.reaction onR v true target)
  | _ => unsup "then on a non-promise"

/-- PromiseResolve(%Promise%, v): a promise of this library as it is, anything else wrapped. -/
def promiseResolve (v : Val) : JS Ref := do
  if let .ref a := v then
    let o ← load a
    if (o.kind matches .promise ..) && o.proto.isNone && (ownSlot o (Str.ofString "constructor")).isNone then
      return a
  let p ← newPromise
  resolvePromise p v
  return p

/-- CreateResolvingFunctions: `resolve` and `reject` sharing one already-resolved flag (a cell,
also returned). -/
def resolvingFunctionsF (p : Ref) : JS (Val × Val × Val) := do
  let flag ← cellNew (.bool false)
  let res ← alloc { kind := .native "resolve" #[.ref p, flag], props := #[] }
  let rej ← alloc { kind := .native "reject" #[.ref p, flag], props := #[] }
  return (.ref res, .ref rej, flag)

def resolvingFunctions (p : Ref) : JS (Val × Val) := do
  let (res, rej, _) ← resolvingFunctionsF p
  return (res, rej)

end JsLean
