import JsLean.Core

/-! Async generator objects (ECMA-262 §27.6): the request queue and its draining. The body's
suspension points (`agenStart`, `agenYield`) and its run (`agenRun`) are in `ForAwait.lean`.

A generator's state is an object of kind `.native "agenState"`, its data
`#[state, coro, mode, generator, (mode, value, promise)…]`:
- state: 0 suspended at the start, 1 suspended at a `yield`, 2 executing, 3 awaiting a
  `return()` value, 4 completed;
- coro: the parked continuation of the body (`Coro` id) while suspended;
- mode: how that continuation resumes: 0 `next`, 1 `throw`, 2 `return`;
- the queue of requests: `next(x)` 0, `throw(x)` 1, `return(x)` 2, each with its promise.

A suspended body resumes in a job (`Job.reaction (.coro id)`): a parked continuation is only
reachable from the job loop. A `next()` therefore resumes the body one microtask later than
the specification's synchronous AsyncGeneratorResumeNext. -/

namespace JsLean

structure AGen where
  state : Nat := 0
  coro : Nat := 0
  mode : Nat := 0
  gen : Val := .undef
  queue : Array (Nat × Val × Ref) := #[]

def AGen.data (g : AGen) : Array Val :=
  g.queue.foldl (init := #[.num g.state.toFloat, .num g.coro.toFloat, .num g.mode.toFloat, g.gen])
    fun acc (m, x, p) => (acc.push (.num m.toFloat)).push x |>.push (.ref p)

def agenReqs : List Val → Option (List (Nat × Val × Ref))
  | .num m :: x :: .ref p :: tl => do return (m.toUInt64.toNat, x, p) :: (← agenReqs tl)
  | [] => some []
  | _ => none

def AGen.ofData (xs : Array Val) : Option AGen := do
  let nat (v : Val) : Option Nat := match v with
    | .num f => some f.toUInt64.toNat
    | _ => none
  let state ← nat (← xs[0]?)
  let coro ← nat (← xs[1]?)
  let mode ← nat (← xs[2]?)
  let gen ← xs[3]?
  return { state, coro, mode, gen, queue := (← agenReqs (xs.extract 4 xs.size).toList).toArray }

def agenRef (s : Val) : JS Ref := do
  match s with
  | .ref a => return a
  | _ => unsup "not an async generator state"

def agenGet (s : Val) : JS AGen := do
  match (← load (← agenRef s)).kind with
  | .native "agenState" xs => match AGen.ofData xs with
    | some g => return g
    | none => unsup "async generator state"
  | _ => unsup "not an async generator state"

def agenSet (s : Val) (g : AGen) : JS Unit := do
  let a ← agenRef s
  store a { (← load a) with kind := .native "agenState" g.data }

def iterResultObj (v : Val) (done : Bool) : JS Val :=
  newObject #[(Str.ofString "value", v), (Str.ofString "done", .bool done)]

/-- A generator's state and the generator object: `next`, `return`, `throw` and
`[Symbol.asyncIterator]` as non-enumerable members. -/
def agenNew : JS Val := do
  let s := Val.ref (← alloc { kind := .native "agenState" ({} : AGen).data, props := #[] })
  let fn (n : String) (data : Array Val) : JS Val := do
    return .ref (← alloc { kind := .native n data, props := #[] })
  let g ← alloc { kind := .plain, props := #[] }
  let o ← load g
  store g { o with hidden := #[
    (Str.ofString "next", .data (← fn "agenNext" #[s])),
    (Str.ofString "return", .data (← fn "agenReturn" #[s])),
    (Str.ofString "throw", .data (← fn "agenThrow" #[s])),
    (Str.ofString "@@Symbol.asyncIterator", .data (← fn "valueThunk" #[.ref g]))] }
  agenSet s { (← agenGet s) with gen := .ref g }
  return s

/-- The generator object of state `s`. -/
def agenObject (s : Val) : JS Val := do return (← agenGet s).gen

/-- A `return(x)` resuming a suspended body: the value thrown through it (past its `catch`
clauses, through its `finally` blocks) to the generator's completion. -/
def agenReturnMark (v : Val) : JS Val := do
  return .ref (← alloc { kind := .native "agenReturnMark" #[v], props := #[] })

/-- The value of a `return(x)` mark, if `v` is one. -/
def agenReturnValue? (v : Val) : JS (Option Val) := do
  match v with
  | .ref a => match (← load a).kind with
    | .native "agenReturnMark" #[x] => return some x
    | _ => return none
  | _ => return none

/-- Whether a value thrown in a generator body is a `return(x)` mark (`catch` rethrows it). -/
def agenIsReturn (v : Val) : JS Bool := do return (← agenReturnValue? v).isSome

/-- AsyncGeneratorDrainQueue / AsyncGeneratorResumeNext: answer the requests a completed
generator can answer at once; resume a suspended body with the first request. -/
def agenDrain (s : Val) : JS Unit := do
  for _ in [0:(← agenGet s).queue.size + 1] do
    let g ← agenGet s
    if g.state == 2 || g.state == 3 then return
    let some (mode, x, p) := g.queue[0]? | return
    -- `return` or `throw` before the body started: it never runs
    let g := if g.state == 0 && mode != 0 then { g with state := 4 } else g
    if g.state == 4 then
      let rest := g.queue.extract 1 g.queue.size
      if mode == 0 then
        agenSet s { g with queue := rest }
        resolvePromise p (← iterResultObj .undef true)
      else if mode == 1 then
        agenSet s { g with queue := rest }
        rejectPromise p x
      else
        -- AsyncGeneratorAwaitReturn: the value awaited, then the request answered
        agenSet s { g with state := 3 }
        let q ← promiseResolve x
        let onF ← alloc { kind := .native "agenReturned" #[s], props := #[] }
        let onR ← alloc { kind := .native "agenReturnRejected" #[s], props := #[] }
        performThen q (.fn (.ref onF)) (.fn (.ref onR)) none
        return
    else
      agenSet s { g with state := 2, mode }
      enqueue (.reaction (.coro g.coro) x (mode == 1) none)
      return

/-- `next(x)`, `throw(x)`, `return(x)` (mode 0, 1, 2): queue the request, a promise of its
iterator result. -/
def agenRequest (s : Val) (mode : Nat) (x : Val) : JS Val := do
  let p ← newPromise
  let g ← agenGet s
  agenSet s { g with queue := g.queue.push (mode, x, p) }
  agenDrain s
  return .ref p

/-- AsyncGeneratorCompleteStep for the first request, then the rest drained. -/
def agenSettleFirst (s : Val) (r : Except Val Val) (done : Bool) (state : Nat) : JS Unit := do
  let g ← agenGet s
  let some (_, _, p) := g.queue[0]? | unsup "an async generator step with no request"
  agenSet s { g with state, queue := g.queue.extract 1 g.queue.size }
  match r with
  | .ok v => resolvePromise p (← iterResultObj v done)
  | .error e => rejectPromise p e

/-- The body completed (its return value, or a throw), or a completed generator's `return(x)`
request has its value awaited. -/
def agenComplete (s : Val) (r : Except Val Val) : JS Unit := do
  agenSettleFirst s r true 4
  agenDrain s

end JsLean
