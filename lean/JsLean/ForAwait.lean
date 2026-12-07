import JsLean.Platform
import JsLean.Promise

/-! `for await (x of xs)`: the iterator `xs[Symbol.asyncIterator]()` when `xs` has one (a stream,
an async generator object), stepped lazily, each `next()` result awaited; otherwise the values of
a sync iterable (CreateAsyncFromSyncIterator), each step settling after the value's own promise. -/

namespace JsLean

/-- The key `[Symbol.asyncIterator]` stands for (the platform shims' well-known symbols). -/
def asyncIteratorKey : Key := Str.ofString "@@Symbol.asyncIterator"

/-- The key `[Symbol.iterator]` stands for. -/
def iteratorKey : Key := Str.ofString "@@Symbol.iterator"

/-- GetIterator(xs, sync) for an object with its own `[Symbol.iterator]` (own or inherited): the
iterator it returns, which must be a built-in one over a snapshot (an array's, a Map's or a Set's
`values()`/`entries()`/`keys()`), so `iterate` reads it whole with no `next()` of the program's
running. Built-in iterables and anything else are returned as they are for `iterate`. -/
def iterableOf (d : Dispatch) (v : Val) : JS Val := do
  let .ref a := v | return v
  match (← load a).kind with
  | .array | .set _ | .map _ | .native .. => return v
  | _ =>
    let m ← getPropP d v iteratorKey
    if m matches .undef || m matches .null then return v
    let it ← callVal d m v #[]
    if let .ref b := it then
      if let .native "iter" _ := (← load b).kind then return it
    unsup "an iterator a program defines (only a built-in iterator over a snapshot is modelled)"

/-- GetIterator(xs, async): the async iterator, or a sync iterable's values behind a marker. -/
def forAwaitOpen (d : Dispatch) (v : Val) : JS Val := do
  if let .ref a := v then
    -- (built-in collections and platform values have no `[Symbol.asyncIterator]`)
    match (← load a).kind with
    | .array | .set _ | .map _ | .native .. => pure ()
    | _ =>
      let m ← getPropP d v asyncIteratorKey
      unless m matches .undef || m matches .null do
        return ← callVal d m v #[]
  let arr ← newArray (← forAwaitItems v)
  return .ref (← alloc { kind := .native "forAwaitSync" #[arr, .num 0], props := #[] })

/-- One step: a promise of the iterator result (`{ value, done }`). -/
def forAwaitStep (d : Dispatch) (it : Val) : JS Val := do
  if let .ref a := it then
    let o ← load a
    if let .native "forAwaitSync" #[.ref arr, .num i] := o.kind then
      let xs := arrayElems (← load arr)
      let n := i.toUInt64.toNat
      if h : n < xs.size then
        store a { o with kind := .native "forAwaitSync" #[.ref arr, .num (n + 1).toFloat] }
        return ← forAwaitNext xs[n]
      -- the last step: settles as late as a value's would, done
      let q ← promiseResolve .undef
      let p ← newPromise
      let fin ← alloc { kind := .native "iterDone" #[], props := #[] }
      performThen q (.fn (.ref fin)) .none (some p)
      return .ref p
  callMethodP d it "next" #[]

/-- AsyncIteratorClose when the body throws: what to await before the throw goes on (the
iterator's `return()` result, or nothing for a sync iterable's values). -/
def forAwaitClose (d : Dispatch) (it : Val) : JS Val := do
  if let .ref a := it then
    if let .native "forAwaitSync" _ := (← load a).kind then return .undef
  let r ← getPropP d it (Str.ofString "return")
  if r matches .undef || r matches .null then return .undef
  callVal d r it #[]

/-! ## Async generator bodies (the queue is in `AsyncGen.lean`) -/

/-- A suspended body resumed by a request: `next(x)` goes on with `x`, `throw(x)` throws it,
`return(x)` awaits `x` and returns it (a mark thrown through the body's `finally` blocks). -/
def agenResume (s : Val) (r : Except Val Val) (k : Val → JS Unit) (ek : Abrupt → JS Unit) :
    JS Unit := do
  match r with
  | .error x => ek (.throw x)
  | .ok x =>
    if (← agenGet s).mode == 2 then
      awaitV x (fun v => do ek (.throw (← agenReturnMark v))) ek
    else k x

/-- Suspend until the body is resumed (at its start, or at a `yield` no request waits for). -/
def agenSuspend (s : Val) (state : Nat) : AJS Val := fun k ek => do
  -- it resumes in the program instance it runs in (as `awaitV`), whoever makes the request
  let inst := (← get).inst
  let id ← park fun r => do
    let outer := (← get).inst
    modify fun h => { h with inst := inst }
    checkHalted inst
    agenResume s r k ek
    modify fun h => { h with inst := outer }
  agenSet s { (← agenGet s) with state, coro := id }

/-- The start of a generator body: it runs at the first request. -/
def agenStart (s : Val) : AJS Val := agenSuspend s 0

/-- `yield v`: `v` awaited, the first request answered with it; the body goes on at once
with the next request if one waits, else suspends. -/
def agenYield (s : Val) (v : Val) : AJS Val := do
  let v ← awaitV v
  fun k ek => do
    agenSettleFirst s (.ok v) false 2
    let g ← agenGet s
    match g.queue[0]? with
    | some (mode, x, _) =>
      agenSet s { g with mode }
      agenResume s (if mode == 1 then .error x else .ok x) k ek
    | none => agenSuspend s 1 k ek

/-- An async generator's body: run to its start; its completion answers a request. -/
def agenRun (s : Val) (body : AJS Val) : JS Unit :=
  body (fun v => agenComplete s (.ok v)) fun
    | .throw x => do
      match ← agenReturnValue? x with
      | some v => agenComplete s (.ok v)
      | none => agenComplete s (.error x)
    | other => throw other

end JsLean
