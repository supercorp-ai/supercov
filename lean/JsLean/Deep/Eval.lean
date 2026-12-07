import JsLean.Deep.IR
/-!
# The evaluator of translated code as data

`evalE` gives an `Expr` the meaning its generated Lean has. It is generic in the monad, so one
definition runs both a function body (`JS`) and an `async` body (`AJS`, where `await` suspends
through the continuation monad); the library functions generated code calls (`Op`) are this
library's, so the two embeddings share every semantic definition.

Recursion is on fuel (one unit per syntax level), so the kernel can unfold a run.
-/
namespace JsLean.Deep

abbrev Locals := Array DV

/-- How a statement sequence ended. -/
inductive Flow where
  | next (v : DV)
  | ret (v : DV)
  | brk
  | cont
  deriving Inhabited

def bad {α} (what : String) : JS α := throw (.unsup s!"deep evaluator: {what}")

def DV.v : DV → JS Val
  | .val v => pure v
  | _ => bad "expected a value"

def DV.b : DV → JS Bool
  | .bool b => pure b
  | _ => bad "expected a Bool"

def DV.n : DV → JS Nat
  | .nat n => pure n
  | _ => bad "expected a Nat"

def DV.f : DV → JS Float
  | .num f => pure f
  | .nat n => pure (Float.ofNat n)
  | _ => bad "expected a Float"

def DV.s : DV → JS String
  | .str s => pure s
  | .jstr s => pure s.toString
  | _ => bad "expected a String"

def DV.js : DV → JS Str
  | .jstr s => pure s
  | .str s => pure (Str.ofString s)
  | _ => bad "expected a Str"

def DV.vs : DV → JS (Array Val)
  | .vals xs => pure xs
  | .arr xs => xs.mapM DV.v
  | _ => bad "expected an Array Val"

def DV.d : DV → JS Dispatch
  | .disp d => pure d
  | _ => bad "expected a Dispatch"

def DV.kvs : DV → JS (Array (Key × Val))
  | .arr xs => xs.mapM fun
    | .tup k v => do return (← k.js, ← v.v)
    | _ => bad "expected a (Key × Val)"
  | .vals #[] => pure #[]
  | _ => bad "expected an Array (Key × Val)"

def DV.keys : DV → JS (Array Key)
  | .arr xs => xs.mapM DV.js
  | .vals #[] => pure #[]
  | _ => bad "expected an Array Key"

/-- `#[a, b, …]`: an `Array Val` when every element is a value. -/
def mkArr (xs : Array DV) : DV :=
  if xs.all (fun | .val _ => true | _ => false) then
    .vals (xs.map fun | .val v => v | _ => .undef)
  else .arr xs

def DV.toArr : DV → Option (Array DV)
  | .vals xs => some (xs.map .val)
  | .arr xs => some xs
  | _ => none

def vOf (x : JS Val) : JS DV := return .val (← x)
def uOf (x : JS Unit) : JS DV := do x; return .unit

/-- The library functions, on evaluated arguments. -/
def opJS (o : Op) (a : Array DV) : JS DV := do
  let g (i : Nat) : DV := a[i]?.getD .unit
  match o with
  | .cellGet => vOf (cellGet (← (g 0).v))
  | .cellSet => uOf (cellSet (← (g 0).v) (← (g 1).v))
  | .cellNew => vOf (cellNew (← (g 0).v))
  | .cellNewTDZ => vOf cellNewTDZ
  | .resolveExt => vOf (resolveExt (← (g 0).v))
  | .newObject => vOf (newObject (← (g 0).kvs))
  | .newArray => vOf (newArray (← (g 0).vs))
  | .newClosure => vOf (newClosure (← (g 0).n) (← (g 1).vs))
  | .newFunction => vOf (newFunction (← (g 0).n) (← (g 1).vs))
  | .negate => vOf (negate (← (g 0).v))
  | .regexNew => vOf (regexNew (← (g 0).s) (← (g 1).s))
  | .bigintLit => vOf (bigintLit (← (g 0).s))
  | .arg => return .val (arg (← (g 0).vs) (← (g 1).n))
  | .truthy => return .bool (truthy (← (g 0).v))
  | .isNullish => return .bool (isNullish (← (g 0).v))
  | .toNum => return .num (← toNum (← (g 0).v))
  | .toStrP => return .jstr (← toStrP (← (g 0).v))
  | .toStr => return .jstr (← toStr (← (g 0).v))
  | .toKey => return .jstr (← toKey (← (g 0).v))
  | .strOfString => return .jstr (← (g 0).js)
  | .valStr => return .val (.str (← (g 0).js))
  | .valNum => return .val (.num (← (g 0).f))
  | .valBool => return .val (.bool (← (g 0).b))
  | .valExt => return .val (.ext (← (g 0).s))
  | .valRef => return .val (.ref (← (g 0).n))
  | .floatOfBits => return .num (Float.ofBits (← (g 0).n).toUInt64)
  | .floatOfNat => return .num (Float.ofNat (← (g 0).n))
  | .builtinGetP => vOf (builtinGetP (← (g 0).d) (← (g 1).v) (← (g 2).s))
  | .getVP => vOf (getVP (← (g 0).d) (← (g 1).v) (← (g 2).v))
  | .getPropP => vOf (getPropP (← (g 0).d) (← (g 1).v) (← (g 2).js))
  | .putV => uOf (putV (← (g 0).v) (← (g 1).v) (← (g 2).v))
  | .putVP => uOf (putVP (← (g 0).d) (← (g 1).v) (← (g 2).v) (← (g 3).v))
  | .putVD => uOf (putVD (← (g 0).d) (← (g 1).v) (← (g 2).v) (← (g 3).v))
  | .callMethodP => vOf (callMethodP (← (g 0).d) (← (g 1).v) (← (g 2).s) (← (g 3).vs))
  | .callValP => vOf (callValP (← (g 0).d) (← (g 1).v) (← (g 2).v) (← (g 3).vs))
  | .globalCallP => vOf (globalCallP (← (g 0).d) (← (g 1).s) (← (g 2).vs))
  | .constructP => vOf (constructP (← (g 0).d) (← (g 1).v) (← (g 2).vs))
  | .deleteProp => vOf (deleteProp (← (g 0).v) (← (g 1).v))
  | .hasIn => vOf (hasIn (← (g 0).v) (← (g 1).v))
  | .spreadIntoP => uOf (spreadIntoP (← (g 0).d) (← (g 1).v) (← (g 2).v))
  | .objectRestP => vOf (objectRestP (← (g 0).d) (← (g 1).v) (← (g 2).keys))
  | .iterate => return .vals (← iterate (← (g 0).v))
  | .forInKeys => return .vals (← forInKeys (← (g 0).v))
  | .addP => vOf (addP (← (g 0).v) (← (g 1).v))
  | .sub => vOf (sub (← (g 0).v) (← (g 1).v))
  | .mul => vOf (mul (← (g 0).v) (← (g 1).v))
  | .div => vOf (div (← (g 0).v) (← (g 1).v))
  | .rem => vOf (rem (← (g 0).v) (← (g 1).v))
  | .expo => vOf (expo (← (g 0).v) (← (g 1).v))
  | .bitOr => vOf (bitOr (← (g 0).v) (← (g 1).v))
  | .bitAnd => vOf (bitAnd (← (g 0).v) (← (g 1).v))
  | .bitXor => vOf (bitXor (← (g 0).v) (← (g 1).v))
  | .bitNot => vOf (bitNot (← (g 0).v))
  | .shl => vOf (shl (← (g 0).v) (← (g 1).v))
  | .sar => vOf (sar (← (g 0).v) (← (g 1).v))
  | .shr => vOf (shr (← (g 0).v) (← (g 1).v))
  | .seqP => vOf (seqP (← (g 0).v) (← (g 1).v))
  | .sneP => vOf (sneP (← (g 0).v) (← (g 1).v))
  | .leqP => vOf (leqP (← (g 0).v) (← (g 1).v))
  | .lneP => vOf (lneP (← (g 0).v) (← (g 1).v))
  | .strictEqP => return .bool (← strictEqP (← (g 0).v) (← (g 1).v))
  | .lt => vOf (lt (← (g 0).v) (← (g 1).v))
  | .gt => vOf (gt (← (g 0).v) (← (g 1).v))
  | .le => vOf (le (← (g 0).v) (← (g 1).v))
  | .ge => vOf (ge (← (g 0).v) (← (g 1).v))
  | .typeOfP => vOf (typeOfP (← (g 0).v))
  | .typeOfGlobalP => vOf (typeOfGlobalP (← (g 0).s))
  | .instanceOfP => vOf (instanceOfP (← (g 0).d) (← (g 1).v) (← (g 2).v))
  | .classDefine => vOf (classDefine (← (g 0).n) (← (g 1).vs) (← (g 2).b) (← (g 3).v) (← (g 4).v))
  | .classProto => vOf (classProto (← (g 0).v))
  | .classMember => vOf (classMember (← (g 0).v) (← (g 1).b) (← (g 2).s) (← (g 3).n))
  | .defineMethod => uOf (defineMethod (← (g 0).v) (← (g 1).v) (← (g 2).v))
  | .defineField => uOf (defineField (← (g 0).v) (← (g 1).v) (← (g 2).v))
  | .defineAccessor => uOf (defineAccessor (← (g 0).v) (← (g 1).v) (← (g 2).v) (← (g 3).v))
  | .defineLiteralAccessor =>
    uOf (defineLiteralAccessor (← (g 0).v) (← (g 1).v) (← (g 2).v) (← (g 3).v))
  | .checkThis => vOf (checkThis (← (g 0).v))
  | .allocThis => vOf (allocThis (← (g 0).v))
  | .runFields => uOf (runFields (← (g 0).d) (← (g 1).v) (← (g 2).v))
  | .superCall => vOf (superCall (← (g 0).d) (← (g 1).v) (← (g 2).v) (← (g 3).v) (← (g 4).vs))
  | .superGet => vOf (superGet (← (g 0).d) (← (g 1).v) (← (g 2).b) (← (g 3).v) (← (g 4).v))
  | .tick => uOf tick
  | .throwVal => throwVal (← (g 0).v)
  | .unsup => unsup (← (g 0).s)
  | .typeError => typeError (← (g 0).s)
  | .throwAbrupt => match g 0 with
    | .abrupt e => throw e
    | _ => bad "throw of a non-Abrupt"
  | .discard => return .unit
  | .awaitV => bad "await outside an async body"
  | .promiseResolve => return .nat (← promiseResolve (← (g 0).v))
  | .forAwaitNext => vOf (forAwaitNext (← (g 0).v))
  | .forAwaitItems => return .vals (← forAwaitItems (← (g 0).v))
  | .forAwaitOpen => vOf (forAwaitOpen (← (g 0).d) (← (g 1).v))
  | .iterableOf => vOf (iterableOf (← (g 0).d) (← (g 1).v))
  | .forAwaitStep => vOf (forAwaitStep (← (g 0).d) (← (g 1).v))
  | .forAwaitClose => vOf (forAwaitClose (← (g 0).d) (← (g 1).v))
  | .moduleAwaits => uOf (moduleAwaits (← (g 0).v))
  | .agenNew => vOf agenNew
  | .agenObject => vOf (agenObject (← (g 0).v))
  | .agenIsReturn => return .bool (← agenIsReturn (← (g 0).v))
  | .agenStart | .agenYield => bad "a generator suspension outside an async body"
  | .sgenNew => vOf (sgenNew (← (g 0).n) (← (g 1).vs) (← (g 2).v) (← (g 3).vs))
  | .sgenBodyState => vOf (sgenBodyState (← (g 0).vs))
  | .sgenArgs => return .vals (sgenArgs (← (g 0).vs))
  | .sgenYield => bad "a generator suspension outside a generator body"
  | .forOfIter => do
    match ← forOfIter (← (g 0).d) (← (g 1).v) with
    | .vals xs => return .vals xs
    | .gen s first => return .gen s first
  | .pureUnit => return .unit
  | .nadd => match g 0, g 1 with
    | .nat x, .nat y => return .nat (x + y)
    | x, y => return .num ((← x.f) + (← y.f))
  | .nsub => match g 0, g 1 with
    | .nat x, .nat y => return .nat (x - y)
    | x, y => return .num ((← x.f) - (← y.f))
  | .nmul => match g 0, g 1 with
    | .nat x, .nat y => return .nat (x * y)
    | x, y => return .num ((← x.f) * (← y.f))
  | .append => match g 0, g 1 with
    | .jstr x, .jstr y => return .jstr (x ++ y)
    | .str x, .str y => return .str (x ++ y)
    | .vals x, .vals y => return .vals (x ++ y)
    | x, y => match x.toArr, y.toArr with
      | some x, some y => return mkArr (x ++ y)
      | _, _ => bad "++ of these values"
  | .not => return .bool !(← (g 0).b)
  | .neg => return .num (-(← (g 0).f))
  | .beq | .bne =>
    let r ← match g 0, g 1 with
      | .nat x, .nat y => pure (x == y)
      | .bool x, .bool y => pure (x == y)
      | .str x, .str y => pure (x == y)
      | .jstr x, .jstr y => pure (x == y)
      | _, _ => bad "== of these values"
    return .bool (if o == .beq then r else !r)
  | .idxBang | .idxOpt =>
    let i ← (g 1).n
    let r : Option DV := match g 0 with
      | .vals xs => xs[i]?.map .val
      | .arr xs => xs[i]?
      | _ => none
    if o == .idxOpt then return .opt r
    match r with
    | some x => return x
    | none => bad "index out of bounds"
  | .getD => match g 0 with
    | .opt (some x) => return x
    | .opt none => return g 1
    | _ => bad "getD of a non-Option"
  | .size => match g 0 with
    | .vals xs => return .nat xs.size
    | .arr xs => return .nat xs.size
    | _ => bad "size of a non-array"
  | .extract => match g 0 with
    | .vals xs => return .vals (xs.extract (← (g 1).n) (← (g 2).n))
    | .arr xs => return .arr (xs.extract (← (g 1).n) (← (g 2).n))
    | _ => bad "extract of a non-array"
  | .push => match g 0, g 1 with
    | .vals xs, .val v => return .vals (xs.push v)
    | .arr xs, x => return .arr (xs.push x)
    | _, _ => bad "push"
  | .linkD => match g 0 with
    | .link l => return .disp l.d
    | _ => bad "lk.d of a non-Link"
  | .linkMod => match g 0 with
    | .link l => return .vals l.mod
    | _ => bad "lk.mod of a non-Link"
  | .linkBase => match g 0 with
    | .link l => return .nat l.base
    | _ => bad "lk.base of a non-Link"
  | .toFloat => return .num (← (g 0).f)
  | .ndiv => match g 0, g 1 with
    | .nat x, .nat y => return .nat (x / y)
    | x, y => return .num ((← x.f) / (← y.f))
  | .mkThrow => return .abrupt (.throw (← (g 0).v))
  | .privGet => vOf (privGet (← (g 0).v) (← (g 1).v) (← (g 2).s))
  | .privSet => uOf (privSet (← (g 0).v) (← (g 1).v) (← (g 2).s) (← (g 3).v))
  | .privDefine => uOf (privDefine (← (g 0).v) (← (g 1).v) (← (g 2).s) (← (g 3).v))
  | .privHas => vOf (privHas (← (g 0).v) (← (g 1).v) (← (g 2).s))
  | .ctorResult => vOf (ctorResult (← (g 0).b) (← (g 1).v) (← (g 2).v))
  | .globalCall => vOf (globalCall (← (g 0).d) (← (g 1).s) (← (g 2).vs))
  | .callVal => vOf (callVal (← (g 0).d) (← (g 1).v) (← (g 2).v) (← (g 3).vs))

/-- A monad translated code runs in: `JS`, or `AJS` for an `async` body. `cross` says which
nested construct leaves it: in `JS` an `asyncRun` body, in `AJS` a `liftJS` step. -/
class DeepM (m : Type → Type) extends Monad m, MonadExceptOf Abrupt m, MonadFinally m where
  js {α} : JS α → m α
  await : Val → m Val
  /-- A suspension point of an async generator body. -/
  ajs : AJS Val → m Val
  isAsync : Bool

instance : DeepM JS where
  js x := x
  await _ := bad "await outside an async body"
  ajs _ := bad "a generator suspension outside an async body"
  isAsync := false

instance : DeepM AJS where
  js x := liftJS x
  await v := awaitV v
  ajs x := x
  isAsync := true

/-- Does `p` match `x`? Binds the pattern's variables. -/
def matchPat (p : Pat) (x : DV) (l : Locals) : Option Locals :=
  match p, x with
  | .wild, _ => some l
  | .var s, x => some (l.set! s x)
  | .nat n, .nat m => if n == m then some l else none
  | .str s, .str t => if s == t then some l else none
  | .ctor "throw" #[p], .abrupt (.throw v) => matchPat p (.val v) l
  | .ctor "fuel" #[], .abrupt .fuel => some l
  | .ctor "unsup" #[p], .abrupt (.unsup w) => matchPat p (.str w) l
  | .ctor "undef" #[], .val .undef => some l
  | .ctor "null" #[], .val .null => some l
  | .ctor "bool" #[p], .val (.bool b) => matchPat p (.bool b) l
  | .ctor "num" #[p], .val (.num f) => matchPat p (.num f) l
  | .ctor "str" #[p], .val (.str s) => matchPat p (.jstr s) l
  | .ctor "ref" #[p], .val (.ref r) => matchPat p (.nat r) l
  | .ctor "ext" #[p], .val (.ext n) => matchPat p (.str n) l
  | .ctor "true" #[], .bool true => some l
  | .ctor "false" #[], .bool false => some l
  | .ctor "some" #[p], .opt (some x) => matchPat p x l
  | .ctor "none" #[], .opt none => some l
  | _, _ => none

section
variable {m : Type → Type} [DeepM m] (M : Module)
  (hook : Nat → Option DV → Expr → StateT Locals m DV)

abbrev EM (m : Type → Type) := StateT Locals m

def failE {α} (what : String) : EM m α := fun _ => DeepM.js (bad what)

def liftOp (o : Op) (a : Array DV) : EM m DV := fun l => do
  match o with
  | .awaitV => match a[0]? with
    | some (DV.val v) => return (DV.val (← DeepM.await v), l)
    | _ => DeepM.js (bad "await of a non-value")
  | .agenStart => match a[0]? with
    | some (DV.val s) => return (DV.val (← DeepM.ajs (agenStart s)), l)
    | _ => DeepM.js (bad "agenStart of a non-value")
  | .agenYield => match a[0]?, a[1]? with
    | some (DV.val s), some (DV.val v) => return (DV.val (← DeepM.ajs (agenYield s v)), l)
    | _, _ => DeepM.js (bad "agenYield of a non-value")
  | .sgenYield => match a[0]?, a[1]? with
    | some (DV.val s), some (DV.val v) => return (DV.val (← DeepM.ajs (sgenYield s v)), l)
    | _, _ => DeepM.js (bad "sgenYield of a non-value")
  | _ => return (← DeepM.js (opJS o a), l)

mutual
/-- Evaluate an expression: run it (generated code's terms are actions or pure values; both
evaluate left to right, as Lean's nested actions do). -/
def evalE : Nat → Expr → EM m DV
  | 0, _ => throw .fuel
  | fuel + 1, e => match e with
    | .lit v => pure v
    | .var s => do return (← get)[s]?.getD .unit
    | .op o args => do liftOp o (← evalArgs fuel args)
    | .call i args => do
      let vs ← evalArgs fuel args
      match M.defs[i]? with
      | none => failE "call of an unknown definition"
      | some df =>
        let l0 := vs ++ Array.replicate (df.slots - vs.size) DV.unit
        let saved ← get
        set l0
        let r ← evalE fuel df.body
        set saved
        return r
    | .arr xs => do return mkArr (← evalArgs fuel xs)
    | .tup a b => do return .tup (← evalE fuel a) (← evalE fuel b)
    | .block b => do
      match ← evalS fuel b with
      | .next v | .ret v => return v
      | _ => failE "break outside a loop"
    | .ite c t f => do
      match ← evalE fuel c with
      | .bool true => evalE fuel t
      | .bool false => evalE fuel f
      | _ => failE "if on a non-Bool"
    | .and a b => do
      match ← evalE fuel a with
      | .bool true => evalE fuel b
      | .bool false => return .bool false
      | _ => failE "&& on a non-Bool"
    | .or a b => do
      match ← evalE fuel a with
      | .bool true => return .bool true
      | .bool false => evalE fuel b
      | _ => failE "|| on a non-Bool"
    | .matches x p => do
      let v ← evalE fuel x
      return .bool (matchPat p v (← get)).isSome
    | .mtch x alts => do
      let v ← evalE fuel x
      let l ← get
      match alts.findSome? fun (p, b) => (matchPat p v l).map (·, b) with
      | some (l', b) => set l'; evalE fuel b
      | none => failE "no match arm"
    | .liftJS x => if DeepM.isAsync m then hook fuel none x else evalE fuel x
    | .async x => if DeepM.isAsync m then failE "asyncRun in an async body" else hook fuel none x
    | .agen s x => do
      if DeepM.isAsync m then failE "agenRun in an async body" else
      hook fuel (some (← evalE fuel s)) x
    -- a sync generator's body: the hook tells it from an async generator's by the `tup`
    | .sgen s x => do
      if DeepM.isAsync m then failE "sgenRun in an async body" else
      hook fuel (some (.tup .unit (← evalE fuel s))) x
    | .range lo hi => do
      let a ← evalE fuel lo
      let b ← evalE fuel hi
      match a, b with
      | .nat a, .nat b => return .range a b
      | _, _ => failE "range bounds"
    | .letE s v b => do
      let x ← evalE fuel v
      modify (·.set! s x)
      evalE fuel b

def evalArgs : Nat → Array Expr → EM m (Array DV)
  | 0, _ => throw .fuel
  | fuel + 1, xs => xs.mapM (evalE fuel)

/-- Run a statement sequence: the value of its last statement, or how it ended early. -/
def evalS : Nat → Array Stmt → EM m Flow
  | 0, _ => throw .fuel
  | fuel + 1, ss => do
    let mut last : DV := .unit
    for s in ss do
      match ← evalStmt fuel s with
      | .next v => last := v
      | f => return f
    return .next last

def evalStmt : Nat → Stmt → EM m Flow
  | 0, _ => throw .fuel
  | fuel + 1, s => match s with
    | .expr e => do return .next (← evalE fuel e)
    | .bind slot e => do
      let v ← evalE fuel e
      if let some i := slot then modify (·.set! i v)
      return .next .unit
    | .ite c t f => do
      match ← evalE fuel c with
      | .bool true => evalS fuel t
      | .bool false => evalS fuel f
      | _ => failE "if on a non-Bool"
    | .forIn slot coll body => do
      let c ← evalE fuel coll
      let step (x : DV) : EM m (Option Flow) := do
        if let some i := slot then modify (·.set! i x)
        match ← evalS fuel body with
        | .next _ | .cont => return none
        | .brk => return some (.next .unit)
        | .ret v => return some (.ret v)
      match c with
      | .vals xs =>
        for x in xs do
          if let some f ← step (.val x) then return f
        return .next .unit
      | .arr xs =>
        for x in xs do
          if let some f ← step x then return f
        return .next .unit
      | .range lo hi =>
        for i in [lo:hi] do
          if let some f ← step (.nat i) then return f
        return .next .unit
      -- a generator: the loop body between its steps; leaving early closes it (IteratorClose:
      -- after a throw the throw wins over one from `return()`)
      | .gen s first =>
        let jsE {α} (x : JS α) : EM m α := fun l => do return (← DeepM.js x, l)
        let mut cur := first
        for _ in [0:genStepBound] do
          match cur with
          | none => return .next .unit
          | some (x, c) =>
            let r ← tryCatch (do pure (Except.ok (← step (.val x)))) (fun e => pure (Except.error e))
            match r with
            | .error e =>
              tryCatch (do discard (jsE (sgenResume s c 2))) (fun _ => pure ())
              throw e
            | .ok (some f) =>
              discard (jsE (sgenResume s c 2))
              return f
            | .ok none => cur ← jsE (sgenResume s c 0)
        failE "a generator iterated past the step bound"
      | _ => failE "for over a non-collection"
    | .ret e => do return .ret (← evalE fuel e)
    | .brk => pure .brk
    | .cont => pure .cont
    | .tryC body c fin => do
      let run : EM m Flow := evalS fuel body
      let caught : EM m Flow := match c with
        | none => run
        | some (slot, h) => tryCatch run fun e => do
          modify (·.set! slot (.abrupt e))
          evalS fuel h
      match fin with
      | none => caught
      | some f => tryFinally caught (do discard (evalS fuel f))
    | .mtch x alts => do
      let v ← evalE fuel x
      let l ← get
      match alts.findSome? fun (p, b) => (matchPat p v l).map (·, b) with
      | some (l', b) => set l'; evalS fuel b
      | none => failE "no match arm"
end
end

/-! ## Running definitions -/

/-- Expression evaluation in `JS` where an `async` body cannot occur (inside `liftJS`). -/
def evalPlain (M : Module) (fuel : Nat) (e : Expr) : EM JS DV :=
  evalE (m := JS) M (fun _ _ _ => fun _ => bad "asyncRun inside liftJS") fuel e

/-- An `async` body: `liftJS` steps run in `JS`. -/
def evalAsync (M : Module) (fuel : Nat) (e : Expr) : EM AJS DV :=
  evalE (m := AJS) M (fun f _ x => fun l => liftJS ((evalPlain M f x).run l)) fuel e

/-- A function body or module code: `asyncRun` bodies run in `AJS`, returning the promise. -/
def evalSync (M : Module) (fuel : Nat) (e : Expr) : EM JS DV :=
  evalE (m := JS) M (fun f s x => fun l => do
    let body : AJS Val := do
      let (v, _) ← (evalAsync M f x).run l
      match v with
      | .val v => pure v
      | .unit => pure .undef
      | _ => liftJS (bad "async body result")
    match s with
    | none => return (.val (← asyncRun body), l)
    | some (.val s) => agenRun s body; return (.unit, l)
    | some (.tup .unit (.val s)) => sgenRun s body; return (.unit, l)
    | some _ => bad "agenRun of a non-value") fuel e

/-- Run definition `i` of module `M` on its parameters. -/
def runDef (M : Module) (fuel : Nat) (i : Nat) (params : Array DV) : JS DV := do
  match M.defs[i]? with
  | none => bad s!"no definition {i} in {M.name}"
  | some df =>
    let l0 := params ++ Array.replicate (df.slots - params.size) DV.unit
    (evalSync M fuel df.body).run' l0

end JsLean.Deep
