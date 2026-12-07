import JsLean.Platform
import JsLean.Promise
import JsLean.ForAwait
import JsLean.SyncGen
/-!
# Translated code as data

The deep embedding of what `supercov-lean` emits: the generated Lean of a module (its functions,
module code, tables) as an IR value that `Deep.Eval` runs. The IR mirrors the subset of Lean the
translator emits (`do` blocks with mutable locals, `for`, `try`/`catch`/`finally`, `match`, nested
actions) over calls of this library's functions (`Op`), so the evaluator gives a module the
meaning its generated Lean has, and a changed module costs a conversion, not a compile.

Locals are slots (one per binding, numbered per function); a function's parameters come first.
-/
namespace JsLean.Deep

/-- The library functions generated code calls. -/
inductive Op where
  -- Values and cells
  | cellGet | cellSet | cellNew | cellNewTDZ | resolveExt | newObject | newArray | newClosure
  | regexNew | bigintLit | arg | truthy | isNullish | toNum | toStrP | toStr | toKey
  | strOfString | valStr | valNum | valBool | valExt | valRef | floatOfBits | floatOfNat
  -- Properties and calls
  | builtinGetP | getVP | getPropP | putV | putVP | putVD | callMethodP | callValP | globalCallP
  | constructP | deleteProp | hasIn | spreadIntoP | objectRestP | iterate | forInKeys
  -- Operators
  | addP | sub | mul | div | rem | expo | bitOr | bitAnd | bitXor | bitNot | shl | sar | shr
  | seqP | sneP | leqP | lneP | strictEqP | lt | gt | le | ge | typeOfP | typeOfGlobalP | instanceOfP
  -- Classes
  | classDefine | classProto | classMember | defineMethod | defineField | defineAccessor
  | defineLiteralAccessor | checkThis | allocThis | runFields | superCall | superGet
  -- Control
  | tick | throwVal | unsup | typeError | throwAbrupt | discard | awaitV | promiseResolve
  | forAwaitNext | forAwaitItems | moduleAwaits | pureUnit
  -- Lean's own operations on the values generated code builds
  | nadd | nsub | nmul | append | not | neg | beq | bne | idxBang | idxOpt | getD | size | extract
  | linkD | linkMod | linkBase | push | toFloat | ndiv | mkThrow
  | privGet | privSet | privDefine | privHas | ctorResult | callVal | globalCall
  | forAwaitOpen | forAwaitStep | forAwaitClose | iterableOf
  | agenNew | agenObject | agenIsReturn | agenStart | agenYield
  | sgenNew | sgenBodyState | sgenArgs | sgenYield | forOfIter | newFunction | negate
  deriving Inhabited, Repr, BEq, DecidableEq

def Op.all : Array Op := #[
  .cellGet, .cellSet, .cellNew, .cellNewTDZ, .resolveExt, .newObject, .newArray, .newClosure,
  .regexNew, .bigintLit, .arg, .truthy, .isNullish, .toNum, .toStrP, .toStr, .toKey,
  .strOfString, .valStr, .valNum, .valBool, .valExt, .valRef, .floatOfBits, .floatOfNat,
  .builtinGetP, .getVP, .getPropP, .putV, .putVP, .putVD, .callMethodP, .callValP, .globalCallP,
  .constructP, .deleteProp, .hasIn, .spreadIntoP, .objectRestP, .iterate, .forInKeys,
  .addP, .sub, .mul, .div, .rem, .expo, .bitOr, .bitAnd, .bitXor, .bitNot, .shl, .sar, .shr,
  .seqP, .sneP, .leqP, .lneP, .strictEqP, .lt, .gt, .le, .ge, .typeOfP, .typeOfGlobalP, .instanceOfP,
  .classDefine, .classProto, .classMember, .defineMethod, .defineField, .defineAccessor,
  .defineLiteralAccessor, .checkThis, .allocThis, .runFields, .superCall, .superGet,
  .tick, .throwVal, .unsup, .typeError, .throwAbrupt, .discard, .awaitV, .promiseResolve,
  .forAwaitNext, .forAwaitItems, .moduleAwaits, .pureUnit,
  .nadd, .nsub, .nmul, .append, .not, .neg, .beq, .bne, .idxBang, .idxOpt, .getD, .size, .extract,
  .linkD, .linkMod, .linkBase, .push, .toFloat, .ndiv, .mkThrow,
  .privGet, .privSet, .privDefine, .privHas, .ctorResult, .callVal, .globalCall,
  .forAwaitOpen, .forAwaitStep, .forAwaitClose, .iterableOf,
  .agenNew, .agenObject, .agenIsReturn, .agenStart, .agenYield,
  .sgenNew, .sgenBodyState, .sgenArgs, .sgenYield, .forOfIter, .newFunction, .negate]

def Op.index (o : Op) : Nat := (Op.all.findIdx? (· == o)).getD 0

/-- The op a generated-code identifier calls. -/
def Op.ofName : String → Option Op
  | "cellGet" => some .cellGet | "cellSet" => some .cellSet | "cellNew" => some .cellNew
  | "cellNewTDZ" => some .cellNewTDZ | "resolveExt" => some .resolveExt
  | "newObject" => some .newObject | "newArray" => some .newArray | "newClosure" => some .newClosure
  | "regexNew" => some .regexNew | "bigintLit" => some .bigintLit | "arg" => some .arg
  | "truthy" => some .truthy | "isNullish" => some .isNullish | "toNum" => some .toNum
  | "toStrP" => some .toStrP | "toStr" => some .toStr | "toKey" => some .toKey
  | "Str.ofString" => some .strOfString | "Val.str" => some .valStr | "Val.num" => some .valNum
  | "Val.bool" => some .valBool | "Val.ext" => some .valExt | "Val.ref" => some .valRef
  | "Float.ofBits" => some .floatOfBits | "Float.ofNat" => some .floatOfNat
  | "builtinGetP" => some .builtinGetP | "getVP" => some .getVP | "getPropP" => some .getPropP
  | "putV" => some .putV | "putVP" => some .putVP | "putVD" => some .putVD
  | "callMethodP" => some .callMethodP | "callValP" => some .callValP
  | "globalCallP" => some .globalCallP | "constructP" => some .constructP
  | "deleteProp" => some .deleteProp | "hasIn" => some .hasIn | "spreadIntoP" => some .spreadIntoP
  | "objectRestP" => some .objectRestP | "iterate" => some .iterate | "forInKeys" => some .forInKeys
  | "addP" => some .addP | "sub" => some .sub | "mul" => some .mul | "div" => some .div
  | "rem" => some .rem | "expo" => some .expo | "bitOr" => some .bitOr | "bitAnd" => some .bitAnd
  | "bitXor" => some .bitXor | "bitNot" => some .bitNot | "shl" => some .shl | "sar" => some .sar
  | "shr" => some .shr
  | "seqP" => some .seqP | "sneP" => some .sneP | "leqP" => some .leqP | "lneP" => some .lneP
  | "strictEqP" => some .strictEqP | "lt" => some .lt | "gt" => some .gt | "le" => some .le
  | "ge" => some .ge | "typeOfP" => some .typeOfP | "typeOfGlobalP" => some .typeOfGlobalP
  | "instanceOfP" => some .instanceOfP
  | "classDefine" => some .classDefine | "classProto" => some .classProto
  | "classMember" => some .classMember | "defineMethod" => some .defineMethod
  | "defineField" => some .defineField | "defineAccessor" => some .defineAccessor
  | "defineLiteralAccessor" => some .defineLiteralAccessor | "checkThis" => some .checkThis
  | "allocThis" => some .allocThis | "runFields" => some .runFields
  | "superCall" => some .superCall | "superGet" => some .superGet
  | "tick" => some .tick | "throwVal" => some .throwVal | "unsup" => some .unsup
  | "typeError" => some .typeError | "throw" => some .throwAbrupt | "discard" => some .discard
  | "awaitV" => some .awaitV | "promiseResolve" => some .promiseResolve
  | "forAwaitNext" => some .forAwaitNext | "forAwaitItems" => some .forAwaitItems
  | "moduleAwaits" => some .moduleAwaits
  | "forAwaitOpen" => some .forAwaitOpen | "forAwaitStep" => some .forAwaitStep
  | "forAwaitClose" => some .forAwaitClose | "iterableOf" => some .iterableOf
  | "agenNew" => some .agenNew | "agenObject" => some .agenObject
  | "agenIsReturn" => some .agenIsReturn | "agenStart" => some .agenStart
  | "agenYield" => some .agenYield
  | "sgenNew" => some .sgenNew | "sgenBodyState" => some .sgenBodyState
  | "sgenArgs" => some .sgenArgs | "sgenYield" => some .sgenYield | "forOfIter" => some .forOfIter
  | "newFunction" => some .newFunction
  | "negate" => some .negate
  | "Array.size" => some .size | "Array.extract" => some .extract | "Array.push" => some .push
  | "Option.getD" => some .getD
  | "privGet" => some .privGet | "privSet" => some .privSet | "privDefine" => some .privDefine
  | "privHas" => some .privHas | "ctorResult" => some .ctorResult | "callVal" => some .callVal
  | "globalCall" => some .globalCall
  | _ => none

/-- A value the evaluator handles: the types generated code computes with. -/
inductive DV where
  | unit
  | val (v : Val)
  | bool (b : Bool)
  | num (f : Float)
  | nat (n : Nat)
  | str (s : String)
  | jstr (s : Str)
  | vals (xs : Array Val)
  | arr (xs : Array DV)
  | tup (a b : DV)
  | opt (o : Option DV)
  | link (l : Link)
  | disp (d : Dispatch)
  | abrupt (a : Abrupt)
  | range (lo hi : Nat)
  /-- A `for … of` over a generator (never in a module's IR: made by `forOfIter`). -/
  | gen (s : Val) (first : Option (Val × Coro))
  deriving Inhabited

/-- Patterns of `match` and `matches`. -/
inductive Pat where
  | wild
  | var (slot : Nat)
  /-- A constructor of `Val` or `Abrupt`, by name (`throw`, `undef`, …). -/
  | ctor (name : String) (args : Array Pat)
  | nat (n : Nat)
  | str (s : String)
  deriving Inhabited, Repr

mutual
inductive Expr where
  | lit (v : DV)
  | var (slot : Nat)
  | op (o : Op) (args : Array Expr)
  /-- A call of a definition of the same module (`body0 lk`), by its index. -/
  | call (def_ : Nat) (args : Array Expr)
  | arr (xs : Array Expr)
  | tup (a b : Expr)
  /-- A term-level `do` block: a `return` in it ends the block. -/
  | block (b : Array Stmt)
  | ite (c t e : Expr)
  | and (a b : Expr)
  | or (a b : Expr)
  | matches (e : Expr) (p : Pat)
  | mtch (e : Expr) (alts : Array (Pat × Expr))
  /-- `liftJS e` in an `async` body: `e` runs as one `JS` action. -/
  | liftJS (e : Expr)
  | range (lo hi : Expr)
  | letE (slot : Nat) (v b : Expr)
  /-- `asyncRun e`: `e` is an `async` body. -/
  | async (b : Expr)
  /-- `agenRun s e`: `e` is an async generator body, its state `s`. -/
  | agen (s b : Expr)
  /-- `sgenRun s e`: `e` is a sync generator body, its state `s`. -/
  | sgen (s b : Expr)
  deriving Inhabited

inductive Stmt where
  | expr (e : Expr)
  /-- `let x := e`, `let x ← e`, `x := e`, `x ← e` (slot `none` for `_`). -/
  | bind (slot : Option Nat) (e : Expr)
  | ite (c : Expr) (t e : Array Stmt)
  | forIn (slot : Option Nat) (coll : Expr) (body : Array Stmt)
  | ret (e : Expr)
  | brk
  | cont
  /-- `try … catch x => … finally …` (`catch_` `none` when there is no `catch`). -/
  | tryC (body : Array Stmt) (catch_ : Option (Nat × Array Stmt)) (fin : Option (Array Stmt))
  | mtch (e : Expr) (alts : Array (Pat × Array Stmt))
  deriving Inhabited
end

/-- A definition of a module: a translated function (`f12`), module code (`body0`,
`instantiate`), or a constant; its parameters are slots `0 … params - 1`. -/
structure Def where
  name : String
  params : Nat
  slots : Nat
  async : Bool := false
  body : Expr
  deriving Inhabited

/-- A module: its definitions and the tables its generated Lean declares. -/
structure Module where
  name : String
  defs : Array Def
  /-- Per function id `N`: one plus the index of definition `fN`, 0 when untranslated. -/
  fns : Array Nat
  arities : Array Nat
  tdz : Array Bool
  importNames : Array String
  importCanon : Array String
  instantiate : Option Nat
  body : Option Nat
  /-- `functionValue`'s arms: function id ↦ an expression over `mod` (slot 0). -/
  functionValue : Array (Nat × Expr)
  exports : Array (String × Bool × Nat)
  functions : Array (String × Nat × Nat)
  /-- Each function's `name` by id; `?` where the source does not decide it. -/
  names : Array String := #[]
  deriving Inhabited

/-- A linked program (`Program.lean`'s tables) over its modules. -/
structure Program where
  progSize : Nat
  moduleCount : Nat
  shared : Array Bool
  /-- Module names (`M_src_lib_serve`) in program order. -/
  modules : Array String
  /-- Per module: its first function's program-wide id. -/
  bases : Array Nat
  namespaces : Array (Array (String × Bound))
  bindings : Array (Array Bound)
  requests : Array (Array Nat)
  paths : Array String
  exportTable : Array (Array (String × Nat × Nat))
  deriving Inhabited

/-! ## Binary encoding -/

structure Writer where
  out : ByteArray := .empty

namespace Writer
def byte (w : Writer) (b : UInt8) : Writer := ⟨w.out.push b⟩

partial def nat (w : Writer) (n : Nat) : Writer :=
  if n < 128 then w.byte n.toUInt8 else (w.byte (n % 128 + 128).toUInt8).nat (n / 128)

def bool (w : Writer) (b : Bool) : Writer := w.byte (if b then 1 else 0)

def str (w : Writer) (s : String) : Writer :=
  let b := s.toUTF8
  ⟨(w.nat b.size).out ++ b⟩

def u64 (w : Writer) (x : UInt64) : Writer := Id.run do
  let mut w := w
  for i in [0:8] do w := w.byte ((x >>> (8 * i).toUInt64) &&& 0xff).toUInt8
  return w

def arr {α} (w : Writer) (xs : Array α) (f : Writer → α → Writer) : Writer :=
  xs.foldl f (w.nat xs.size)
end Writer

def Writer.val (w : Writer) : Val → Writer
  | .undef => w.byte 0
  | .null => w.byte 1
  | .bool b => (w.byte 2).bool b
  | .num f => (w.byte 3).u64 f.toBits
  | .str s => (w.byte 4).str s.toString
  | .ref r => (w.byte 5).nat r
  | .ext n => (w.byte 6).str n

partial def Writer.dv (w : Writer) : DV → Writer
  | .unit => w.byte 0
  | .val v => (w.byte 1).val v
  | .bool b => (w.byte 2).bool b
  | .num f => (w.byte 3).u64 f.toBits
  | .nat n => (w.byte 4).nat n
  | .str s => (w.byte 5).str s
  | .jstr s => (w.byte 6).str s.toString
  | .abrupt .fuel => w.byte 7
  | .abrupt (.unsup s) => (w.byte 8).str s
  | .vals xs => (w.byte 9).arr xs Writer.val
  | .arr xs => (w.byte 10).arr xs Writer.dv
  | .tup a b => ((w.byte 11).dv a).dv b
  | .opt none => w.byte 12
  | .opt (some x) => (w.byte 13).dv x
  | .range lo hi => ((w.byte 14).nat lo).nat hi
  | _ => w.byte 0

partial def Writer.pat (w : Writer) : Pat → Writer
  | .wild => w.byte 0
  | .var s => (w.byte 1).nat s
  | .ctor n args => ((w.byte 2).str n).arr args Writer.pat
  | .nat n => (w.byte 3).nat n
  | .str s => (w.byte 4).str s

mutual
partial def Writer.expr (w : Writer) : Expr → Writer
  | .lit v => (w.byte 0).dv v
  | .var s => (w.byte 1).nat s
  | .op o args => ((w.byte 2).nat o.index).arr args Writer.expr
  | .call i args => ((w.byte 3).nat i).arr args Writer.expr
  | .arr xs => (w.byte 4).arr xs Writer.expr
  | .tup a b => ((w.byte 5).expr a).expr b
  | .block b => (w.byte 6).arr b Writer.stmt
  | .ite c t e => (((w.byte 7).expr c).expr t).expr e
  | .and a b => ((w.byte 8).expr a).expr b
  | .or a b => ((w.byte 9).expr a).expr b
  | .matches e p => ((w.byte 10).expr e).pat p
  | .mtch e alts => ((w.byte 11).expr e).arr alts fun w (p, x) => (w.pat p).expr x
  | .liftJS e => (w.byte 12).expr e
  | .range lo hi => ((w.byte 13).expr lo).expr hi
  | .letE s v b => (((w.byte 14).nat s).expr v).expr b
  | .async b => (w.byte 15).expr b
  | .agen s b => ((w.byte 16).expr s).expr b
  | .sgen s b => ((w.byte 17).expr s).expr b

partial def Writer.stmt (w : Writer) : Stmt → Writer
  | .expr e => (w.byte 0).expr e
  | .bind s e => ((w.byte 1).optNat s).expr e
  | .ite c t e => ((((w.byte 2).expr c).arr t Writer.stmt).arr e Writer.stmt)
  | .forIn s c b => ((((w.byte 3).optNat s).expr c).arr b Writer.stmt)
  | .ret e => (w.byte 4).expr e
  | .brk => w.byte 5
  | .cont => w.byte 6
  | .tryC b c f =>
    let w := (w.byte 7).arr b Writer.stmt
    let w := match c with
      | none => w.byte 0
      | some (s, h) => ((w.byte 1).nat s).arr h Writer.stmt
    match f with
    | none => w.byte 0
    | some f => (w.byte 1).arr f Writer.stmt
  | .mtch e alts => ((w.byte 8).expr e).arr alts fun w (p, x) => (w.pat p).arr x Writer.stmt

partial def Writer.optNat (w : Writer) : Option Nat → Writer
  | none => w.byte 0
  | some n => (w.byte 1).nat n
end

def Writer.bound (w : Writer) : Bound → Writer
  | .cell k s => ((w.byte 0).nat k).nat s
  | .ext n c => ((w.byte 1).str n).str c

def Writer.def_ (w : Writer) (d : Def) : Writer :=
  ((((w.str d.name).nat d.params).nat d.slots).bool d.async).expr d.body

def Writer.module (w : Writer) (m : Module) : Writer :=
  let w := (w.str m.name).arr m.defs Writer.def_
  let w := w.arr m.fns Writer.nat
  let w := w.arr m.arities Writer.nat
  let w := w.arr m.tdz Writer.bool
  let w := w.arr m.importNames Writer.str
  let w := w.arr m.importCanon Writer.str
  let w := (w.optNat m.instantiate).optNat m.body
  let w := w.arr m.functionValue fun w (n, e) => (w.nat n).expr e
  let w := w.arr m.exports fun w (n, b, k) => ((w.str n).bool b).nat k
  let w := w.arr m.functions fun w (n, l, f) => ((w.str n).nat l).nat f
  w.arr m.names Writer.str

/-! ## Decoding -/

/-- A decoder over a byte array: the position, or the error. -/
abbrev Reader := ReaderT ByteArray (StateT Nat (Except String))

namespace Reader
def byte : Reader UInt8 := do
  let b ← read
  let i ← get
  if h : i < b.size then set (i + 1); return b[i] else throw "unexpected end of IR"

partial def nat : Reader Nat := do
  let b ← byte
  if b < 128 then return b.toNat else return (b.toNat - 128) + 128 * (← nat)

def bool : Reader Bool := return (← byte) != 0

def str : Reader String := do
  let n ← nat
  let b ← read
  let i ← get
  if i + n > b.size then throw "unexpected end of IR"
  set (i + n)
  match String.fromUTF8? (b.extract i (i + n)) with
  | some s => return s
  | none => throw "invalid UTF-8 in IR"

def u64 : Reader UInt64 := do
  let mut x : UInt64 := 0
  for i in [0:8] do x := x ||| ((← byte).toUInt64 <<< (8 * i).toUInt64)
  return x

def arr {α} (f : Reader α) : Reader (Array α) := do
  let n ← nat
  let mut out := Array.mkEmpty n
  for _ in [0:n] do out := out.push (← f)
  return out

def optNat : Reader (Option Nat) := do
  if (← byte) == 0 then return none else return some (← nat)

def val : Reader Val := do
  match ← byte with
  | 0 => return .undef
  | 1 => return .null
  | 2 => return .bool (← bool)
  | 3 => return .num (Float.ofBits (← u64))
  | 4 => return .str (Str.ofString (← str))
  | 5 => return .ref (← nat)
  | 6 => return .ext (← str)
  | t => throw s!"bad value tag {t}"

partial def dv : Reader DV := do
  match ← byte with
  | 0 => return .unit
  | 1 => return .val (← val)
  | 2 => return .bool (← bool)
  | 3 => return .num (Float.ofBits (← u64))
  | 4 => return .nat (← nat)
  | 5 => return .str (← str)
  | 6 => return .jstr (Str.ofString (← str))
  | 7 => return .abrupt .fuel
  | 8 => return .abrupt (.unsup (← str))
  | 9 => return .vals (← arr val)
  | 10 => return .arr (← arr dv)
  | 11 => return .tup (← dv) (← dv)
  | 12 => return .opt none
  | 13 => return .opt (some (← dv))
  | 14 => return .range (← nat) (← nat)
  | t => throw s!"bad literal tag {t}"

partial def pat : Reader Pat := do
  match ← byte with
  | 0 => return .wild
  | 1 => return .var (← nat)
  | 2 => return .ctor (← str) (← arr pat)
  | 3 => return .nat (← nat)
  | 4 => return .str (← str)
  | t => throw s!"bad pattern tag {t}"

mutual
partial def expr : Reader Expr := do
  match ← byte with
  | 0 => return .lit (← dv)
  | 1 => return .var (← nat)
  | 2 =>
    let i ← nat
    let some o := Op.all[i]? | throw s!"bad op {i}"
    return .op o (← arr expr)
  | 3 => return .call (← nat) (← arr expr)
  | 4 => return .arr (← arr expr)
  | 5 => return .tup (← expr) (← expr)
  | 6 => return .block (← arr stmt)
  | 7 => return .ite (← expr) (← expr) (← expr)
  | 8 => return .and (← expr) (← expr)
  | 9 => return .or (← expr) (← expr)
  | 10 => return .matches (← expr) (← pat)
  | 11 => return .mtch (← expr) (← arr do return (← pat, ← expr))
  | 12 => return .liftJS (← expr)
  | 13 => return .range (← expr) (← expr)
  | 14 => return .letE (← nat) (← expr) (← expr)
  | 15 => return .async (← expr)
  | 16 => return .agen (← expr) (← expr)
  | 17 => return .sgen (← expr) (← expr)
  | t => throw s!"bad expression tag {t}"

partial def stmt : Reader Stmt := do
  match ← byte with
  | 0 => return .expr (← expr)
  | 1 => return .bind (← optNat) (← expr)
  | 2 => return .ite (← expr) (← arr stmt) (← arr stmt)
  | 3 => return .forIn (← optNat) (← expr) (← arr stmt)
  | 4 => return .ret (← expr)
  | 5 => return .brk
  | 6 => return .cont
  | 7 =>
    let b ← arr stmt
    let c ← if (← byte) == 0 then pure none else pure (some (← nat, ← arr stmt))
    let f ← if (← byte) == 0 then pure none else pure (some (← arr stmt))
    return .tryC b c f
  | 8 => return .mtch (← expr) (← arr do return (← pat, ← arr stmt))
  | t => throw s!"bad statement tag {t}"
end

def bound : Reader Bound := do
  match ← byte with
  | 0 => return .cell (← nat) (← nat)
  | _ => return .ext (← str) (← str)

def def_ : Reader Def := do
  return { name := ← str, params := ← nat, slots := ← nat, async := ← bool, body := ← expr }

def module : Reader Module := do
  let name ← str
  let defs ← arr def_
  let fns ← arr nat
  let arities ← arr nat
  let tdz ← arr bool
  let importNames ← arr str
  let importCanon ← arr str
  let instantiate ← optNat
  let body ← optNat
  let functionValue ← arr do return (← nat, ← expr)
  let exports ← arr do return (← str, ← bool, ← nat)
  let functions ← arr do return (← str, ← nat, ← nat)
  let names ← arr str
  return { name, defs, fns, arities, tdz, importNames, importCanon, instantiate, body,
           functionValue, exports, functions, names }

def run {α} (r : Reader α) (b : ByteArray) : Except String α :=
  ((ReaderT.run r b).run 0).map (·.1)
end Reader

end JsLean.Deep
