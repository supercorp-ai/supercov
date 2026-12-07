import JsLean.Platform
import JsLean.Promise

/-! `for await (x of xs)`: the iterator `xs[Symbol.asyncIterator]()` when `xs` has one (a stream,
an async generator object), stepped lazily, each `next()` result awaited; otherwise the values of
a sync iterable (CreateAsyncFromSyncIterator), each step settling after the value's own promise. -/

namespace JsLean

/-- The key `[Symbol.asyncIterator]` stands for (the platform shims' well-known symbols). -/
def asyncIteratorKey : Key := Str.ofString "@@Symbol.asyncIterator"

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

end JsLean
