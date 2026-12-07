import JsLean.Builtins
/-!
# `async` functions and the job queue

An `async` function's body runs in `AJS`, a double-barrelled continuation monad over `JS` (a value
continuation and an exception continuation). The translator emits the body as an ordinary `do`
block with `await e` as `(← awaitV (← e))`; Lean's `do` compiler turns loops, `try`/`catch`/
`finally`, early `return` and mutable locals into continuations, so the split at each `await` is
mechanical and nothing is re-run.

`awaitV` follows Await (ECMA-262 §27.7.5.3): PromiseResolve, then PerformPromiseThen with the
continuation as both handlers, and the function returns to its caller. The continuation is parked
(see `Coro`): it is resumed by `runJobs` when the reaction job runs, so ordering is the
specification's — microtasks run in FIFO order when the current job finishes.
-/
namespace JsLean

/-- An `async` function body: value continuation, exception continuation. -/
def AJS (α : Type) : Type := (α → JS Unit) → (Abrupt → JS Unit) → JS Unit

instance : Monad AJS where
  pure a := fun k _ => k a
  bind m f := fun k ek => m (fun a => f a k ek) ek

instance : MonadExceptOf Abrupt AJS where
  throw e := fun _ ek => ek e
  tryCatch m h := fun k ek => m k (fun e => h e k ek)

/-- A `JS` step inside an `async` body: its exceptions go to the body's exception continuation
(and so to its `catch` blocks), never to the code after it. -/
instance : MonadLift JS AJS where
  monadLift m := fun k ek => do
    let r ← tryCatch (Except.ok <$> m) (fun e => pure (Except.error e))
    match r with
    | .ok a => k a
    | .error e => ek e

instance : MonadFinally AJS where
  tryFinally' m fin := fun k ek =>
    m (fun a => fin (some a) (fun b => k (a, b)) ek) (fun e => fin none (fun _ => ek e) ek)

instance : Inhabited (AJS α) := ⟨fun _ ek => ek default⟩

/-- A step of an `async` body that cannot suspend, as one action. -/
def liftJS (m : JS α) : AJS α := monadLift m

/-- `await v`. -/
def awaitV (v : Val) : AJS Val := fun k ek => do
  let p ← promiseResolve v
  -- The function resumes in the program instance it was running in (a spawned child's code
  -- after an `await` still sees its own `process`), whoever runs the reaction job.
  let inst := (← get).inst
  modify fun h => { h with waiting := h.waiting.push inst }
  let id ← park fun r => do
    let outer := (← get).inst
    modify fun h => { h with inst := inst, waiting := h.waiting.erase inst }
    checkHalted inst
    match r with
    | .ok x => k x
    | .error x => ek (.throw x)
    modify fun h => { h with inst := outer }
  performThen p (.coro id) (.coro id) none

/-- A `for await` step over a value of a sync iterable (CreateAsyncFromSyncIterator's `next`):
a promise of the iterator result, settled after the value's own promise. -/
def forAwaitNext (v : Val) : JS Val := do
  let q ← promiseResolve v
  let p ← newPromise
  let unwrap ← alloc { kind := .native "iterResult" #[], props := #[] }
  performThen q (.fn (.ref unwrap)) .none (some p)
  return .ref p

/-- What `for await` iterates: a sync iterable's values (async iterables are not modelled). -/
def forAwaitItems (v : Val) : JS (Array Val) := do
  match v with
  | .ext _ => unsup "for await over an import value"
  | _ => iterate v

/-- Call an `async` function: run its body to the first `await`, return its promise. A JS throw
rejects the promise; `unsup` and `fuel` end the run. -/
def asyncRun (body : AJS Val) : JS Val := do
  let p ← newPromise
  body (fun v => resolvePromise p v) fun
    | .throw v => rejectPromise p v
    | other => throw other
  return .ref p

/-- Record the promise of module code that awaits at its top level. Modules that import it are
evaluated without waiting for it (a model of top-level await for the entry module, whose
runner waits: `moduleAwaited`). -/
def moduleAwaits (p : Val) : JS Unit :=
  modify fun h => { h with globals := h.globals.push ("%module-await", p) }

/-- The latest module promise recorded by `moduleAwaits`, if any. -/
def moduleAwaited : JS (Option Val) := do
  return ((← get).globals.reverse.find? (·.1 == "%module-await")).map (·.2)

/-- Run one job; returns the coroutine pool with what it consumed and parked. -/
def runJob (d : Dispatch) (pool : Array Coro) (j : Job) : JS (Array Coro) := do
  let settleTarget (target : Option Ref) (r : Except Val Val) : JS Unit :=
    match target, r with
    | none, _ => pure ()
    | some t, .ok v => resolvePromise t v
    | some t, .error v => rejectPromise t v
  let (r, log) ← capture do
    match j with
    | .reaction (.coro id) arg rej _ =>
      match pool.find? (·.id == id) with
      | some c => c.resume (if rej then .error arg else .ok arg)
      | none => unsup "resuming an unknown coroutine"
    | .reaction .none arg rej target => settleTarget target (if rej then .error arg else .ok arg)
    | .reaction (.fn f) arg _ target =>
      let r ← try (Except.ok <$> callVal d f .undef #[arg]) catch
        | .throw e => pure (Except.error e)
        | other => throw other
      settleTarget target r
    | .thenable p x thn =>
      let (res, rej) ← resolvingFunctions p
      match thn with
      | none => match x with
        | .ref a => performThen a (.fn res) (.fn rej) none
        | _ => unsup "thenable job on a non-object"
      | some f =>
        try discard (callVal d f x #[res, rej]) catch
          | .throw e => discard (callVal0 d rej .undef #[e])
          | other => throw other
  match r with
  | .error e => throw e
  | .ok () =>
    let pool := match j with
      | .reaction (.coro id) .. => pool.filter (·.id != id)
      | _ => pool
    return pool ++ log

/-- Run `m`, then the job queue until it is empty (at most `maxJobs` jobs, else `fuel`), resuming
the `async` functions `m` and the jobs suspend. Callbacks are called through `d`. An exception from
`m` is rethrown after the queue drains, as a test that throws still lets its promises settle. -/
def runJobs (d : Dispatch) (maxJobs : Nat) (m : JS α) : JS α := do
  let (r, log) ← capture m
  let mut pool := log
  let mut budget := maxJobs
  for _ in [0:maxJobs + 1] do
    let h ← get
    if h.jobs.isEmpty then break
    set { h with jobs := #[] }
    for j in h.jobs do
      if budget == 0 then throw .fuel
      budget := budget - 1
      tick
      pool ← haltable (runJob d pool j) fun _ => pure pool
  match r with
  | .ok a => return a
  | .error e => throw e

/-- A promise's state, for tests and harnesses: `("pending" | "fulfilled" | "rejected", value)`. -/
def promiseState (v : Val) : JS (String × Val) := do
  match v with
  | .ref a =>
    match (← load a).kind with
    | .promise .pending _ => return ("pending", .undef)
    | .promise (.fulfilled x) _ => return ("fulfilled", x)
    | .promise (.rejected x) _ => return ("rejected", x)
    | _ => unsup "not a promise"
  | _ => unsup "not a promise"

end JsLean

namespace JsLean

/-- `JsLean.callExport` for code with promises: initialise the module, call the export, then run
the job queue to quiescence (`runJobs`, through the module's dispatch). -/
def callExportDrained (init : Nat → JS (Array Val))
    (dispatch : Nat → Array Val → Nat → Val → Array Val → Array Val → JS Val)
    (exports : List (String × (Nat ⊕ Nat))) (fuel maxJobs : Nat) (name : String)
    (mkArgs : JS (Array Val)) : JS Val := do
  let mod ← init fuel
  let d := dispatch fuel mod
  runJobs d maxJobs do
    match exports.lookup name with
    | some (.inl fid) => d fid .undef #[] (← mkArgs)
    | some (.inr slot) => callVal d (← cellGet (mod[slot]!)) .undef (← mkArgs)
    | none => unsup s!"no export {name}"

end JsLean
