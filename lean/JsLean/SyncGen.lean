import JsLean.ForAwait

/-! Sync generators (ECMA-262 §27.5), run by the `for … of` that iterates them.

Calling a generator function makes its generator object; the body has not started. Its state
(`.native "sgenState"`) holds the function's own closure, `this` and arguments: the body is the
same translated function called again with the state as one more argument (`sgenBodyState`).

A suspended body is a parked continuation (`Coro`), which cannot live in the heap. The `for … of`
over the generator holds it: `forOfIter` starts the body inside `capture`, keeps the coroutine
the first `yield` parked, and each step resumes it the same way, so the loop body and the
generator body interleave as in JavaScript. A `break`, a `return` or a throw out of the loop body
closes the generator (`return()`: its `finally` blocks run, its `catch` clauses are passed).
Anything else that would resume a body (`next()` called by the program, spread, destructuring)
is outside the model. -/

namespace JsLean

/-- A generator's state: 0 not started, 1 suspended at a `yield`, 2 running, 3 returned (its
value), 4 threw (the value thrown). `mode` is how a suspended body resumes: 0 `next`, 2 `return`. -/
structure SGen where
  state : Nat := 0
  coro : Nat := 0
  value : Val := .undef
  mode : Nat := 0
  gen : Val := .undef
  body : Val := .undef
  this : Val := .undef
  args : Array Val := #[]

def SGen.data (g : SGen) : Array Val :=
  #[.num g.state.toFloat, .num g.coro.toFloat, g.value, .num g.mode.toFloat, g.gen, g.body,
    g.this] ++ g.args

def SGen.ofData? (xs : Array Val) : Option SGen :=
  match (xs[0]? : Option Val), (xs[1]? : Option Val), (xs[2]? : Option Val), (xs[3]? : Option Val),
    (xs[4]? : Option Val), (xs[5]? : Option Val), (xs[6]? : Option Val) with
  | some (.num s), some (.num c), some v, some (.num m), some g, some b, some t =>
    some { state := s.toUInt64.toNat, coro := c.toUInt64.toNat, value := v, mode := m.toUInt64.toNat,
           gen := g, body := b, this := t, args := xs.extract 7 xs.size }
  | _, _, _, _, _, _, _ => none

def sgenGet (s : Val) : JS SGen := do
  let .ref a := s | unsup "not a generator state"
  match (← load a).kind with
  | .native "sgenState" xs => match SGen.ofData? xs with
    | some g => return g
    | none => unsup "generator state"
  | _ => unsup "not a generator state"

def sgenSet (s : Val) (g : SGen) : JS Unit := do
  let .ref a := s | unsup "not a generator state"
  store a { (← load a) with kind := .native "sgenState" g.data }

/-- A call of generator function `fid` (closure captures `cap`): its generator object, with
`next`, `return`, `throw` and `[Symbol.iterator]` as non-enumerable members. -/
def sgenNew (fid : Nat) (cap : Array Val) (this : Val) (args : Array Val) : JS Val := do
  let body ← newClosure fid cap
  let s := Val.ref (← alloc { kind := .native "sgenState" ({ body, this, args } : SGen).data, props := #[] })
  let fn (n : String) (data : Array Val) : JS Val := do
    return .ref (← alloc { kind := .native n data, props := #[] })
  let g ← alloc { kind := .plain, props := #[] }
  let o ← load g
  store g { o with hidden := #[
    (Str.ofString "next", .data (← fn "sgenNext" #[s])),
    (Str.ofString "return", .data (← fn "sgenReturn" #[s])),
    (Str.ofString "throw", .data (← fn "sgenThrow" #[s])),
    (Str.ofString "@@Symbol.iterator", .data (← fn "valueThunk" #[.ref g]))] }
  sgenSet s { (← sgenGet s) with gen := .ref g }
  return .ref g

/-- The state a generator function is called with to run its body (its last argument), else
`undefined`: a program never passes a generator state itself. -/
def sgenBodyState (args : Array Val) : JS Val := do
  match args.back? with
  | some (.ref a) =>
    match (← load a).kind with
    | .native "sgenState" _ => return .ref a
    | _ => return .undef
  | _ => return .undef

/-- The arguments of a body call, less the state. -/
def sgenArgs (args : Array Val) : Array Val := args.pop

/-- The state behind a generator object, if `v` is one. -/
def sgenStateOf? (v : Val) : JS (Option Val) := do
  let .ref a := v | return none
  let o ← load a
  unless o.kind matches .plain do return none
  match o.hidden.find? (·.1 == Str.ofString "next") with
  | some (_, .data (.ref n)) =>
    match (← load n).kind with
    | .native "sgenNext" #[s] => return some s
    | _ => return none
  | _ => return none

/-- `yield v`: the body parks until its consumer resumes it (`next`: with `undefined`;
`return`: a mark thrown through its `finally` blocks). -/
def sgenYield (s : Val) (v : Val) : AJS Val := fun k ek => do
  -- it resumes in the program instance it runs in, whoever resumes it
  let inst := (← get).inst
  let id ← park fun r => do
    let outer := (← get).inst
    modify fun h => { h with inst := inst }
    checkHalted inst
    match r with
    | .error x => ek (.throw x)
    | .ok x =>
      if (← sgenGet s).mode == 2 then ek (.throw (← agenReturnMark x)) else k x
    modify fun h => { h with inst := outer }
  sgenSet s { (← sgenGet s) with state := 1, coro := id, value := v }

/-- A generator's body: its completion (a return value, or a throw) ends the generator. -/
def sgenRun (s : Val) (body : AJS Val) : JS Unit :=
  body (fun v => do sgenSet s { (← sgenGet s) with state := 3, value := v }) fun
    | .throw x => do
      match ← agenReturnValue? x with
      | some v => sgenSet s { (← sgenGet s) with state := 3, value := v }
      | none => sgenSet s { (← sgenGet s) with state := 4, value := x }
    | other => throw other

/-- Put coroutines back into the log (those a step parked that are not the generator's). -/
def relog (cs : Array Coro) : JS Unit := fun _ h => ((.ok (), h), cs)

/-- Run the body until it yields (`some` value and the coroutine to resume) or completes
(`none`; a throw from the body is thrown). -/
def sgenStep (s : Val) (run : JS Unit) : JS (Option (Val × Coro)) := do
  let (r, cs) ← capture run
  if let .error e := r then
    relog cs
    throw e
  let g ← sgenGet s
  match g.state with
  | 1 =>
    match cs.find? (·.id == g.coro) with
    | some c =>
      relog (cs.filter (·.id != g.coro))
      return some (g.value, c)
    | none =>
      relog cs
      unsup "a generator suspended where its consumer cannot resume it"
  | 3 => relog cs; return none
  | 4 => relog cs; throw (.throw g.value)
  | _ => relog cs; unsup "a generator neither suspended nor completed"

/-- The first step: the body runs from its start. -/
def sgenStart (d : Dispatch) (s : Val) : JS (Option (Val × Coro)) := do
  let g ← sgenGet s
  unless g.state == 0 do unsup "iterating a generator that has already started"
  sgenSet s { g with state := 2 }
  sgenStep s (do discard (callVal d g.body g.this (g.args.push s)))

/-- A later step: `next()` (mode 0) or `return()` (mode 2) of a suspended body. -/
def sgenResume (s : Val) (c : Coro) (mode : Nat) : JS (Option (Val × Coro)) := do
  sgenSet s { (← sgenGet s) with state := 2, mode }
  sgenStep s (c.resume (.ok .undef))

/-- What a `for … of` iterates: the values of an iterable, or a generator being run. -/
inductive ForOfIter where
  | vals (xs : Array Val)
  | gen (s : Val) (first : Option (Val × Coro))

/-- GetIterator(xs, sync) for `for … of`: a generator object starts here. -/
def forOfIter (d : Dispatch) (v : Val) : JS ForOfIter := do
  if let some s ← sgenStateOf? v then
    return .gen s (← sgenStart d s)
  return .vals (← iterate (← iterableOf d v))

/-- Bound on a generator's steps in one loop (keeps the definition total). -/
def genStepBound : Nat := 1000000000

/-- The loop over a generator: the loop body between steps. Leaving the loop early closes the
generator: after a `break` or `return` a throw from `return()` propagates; after a throw the
loop's own throw wins (IteratorClose). -/
def genForIn {m : Type → Type} {β : Type} [Monad m] [MonadLiftT JS m] [MonadExceptOf Abrupt m]
    (s : Val) (first : Option (Val × Coro)) (init : β) (f : Val → β → m (ForInStep β)) : m β := do
  let mut cur := first
  let mut acc := init
  for _ in [0:genStepBound] do
    match cur with
    | none => return acc
    | some (x, c) =>
      let r ← tryCatch (do pure (Except.ok (← f x acc))) (fun e => pure (Except.error e))
      match r with
      | .error e =>
        tryCatch (do discard (monadLift (sgenResume s c 2) : m _)) (fun _ => pure ())
        throw e
      | .ok (.done a) =>
        discard (monadLift (sgenResume s c 2) : m _)
        return a
      | .ok (.yield a) =>
        acc := a
        cur ← (monadLift (sgenResume s c 0) : m _)
  monadLift (unsup "a generator iterated past the step bound" : JS β)

instance {m : Type → Type} [Monad m] [MonadLiftT JS m] [MonadExceptOf Abrupt m] :
    ForIn m ForOfIter Val where
  forIn it init f := match it with
    | .vals xs => forIn xs init f
    | .gen s first => genForIn s first init f

end JsLean
