import JsLean.Platform
import JsLean.Promise
/-!
# The event loop

Node's loop, deterministic and without I/O: microtasks (`Heap.jobs`, `runJob`) run until the
queue is empty, then the earliest macrotask (`Heap.timers`: timers, immediates and the events the
platform shims post) runs at its virtual time, and so on until no referenced macrotask is left.
Time moves only when nothing else can run, so a test that waits five seconds costs nothing.

A macrotask that throws records the exception in `Heap.uncaught` (Node's `uncaughtException`)
and the loop goes on; the `node:test` shim reports it against the running test.
-/
namespace JsLean

/-- Run the microtask queue until it is empty. -/
def drainJobs (d : Dispatch) (pool : Array Coro) : JS (Array Coro) := do
  let mut pool := pool
  for _ in [0:loopBound] do
    let h ← get
    if h.jobs.isEmpty then break
    set { h with jobs := #[] }
    for j in h.jobs do
      tick
      pool ← haltable (runJob d pool j) fun _ => pure pool
  return pool
where loopBound := 1000000

/-- Spawned instances that are idle (no referenced timer of their own, no live handle, no
suspended `await`) leave `exiters`: their exit functions, to call (a Node process exits when its
event loop is empty). -/
def idleExits : JS (Array Val) := do
  let h ← get
  if h.exiters.isEmpty then return #[]
  let busy (i : Nat) : Bool :=
    h.held.contains i || h.waiting.contains i || h.timers.any (fun t => t.inst == i && t.refd)
  let (keep, idle) := h.exiters.partition (busy ·.1)
  if idle.isEmpty then return #[]
  set { h with exiters := keep }
  return idle.map (·.2)

/-- Take the next macrotask: the earliest (`due`, then `seq`), when a referenced one is left.
Advances the clock to it and reschedules an interval. -/
def nextTask : JS (Option Timer) := do
  let h ← get
  -- referenced: `refd`, or scheduled by a spawned instance a handle keeps alive
  if !h.timers.any (fun t => t.refd || (t.inst > 0 && h.held.contains t.inst)) then return none
  let pick (acc : Option Timer) (t : Timer) : Option Timer := match acc with
    | none => some t
    | some b => if t.due < b.due || (t.due == b.due && t.seq < b.seq) then some t else some b
  let some t := h.timers.foldl pick none | return none
  let clock := max h.clock t.due
  let rest := h.timers.filter (·.id != t.id)
  let timers := match t.every with
    | some ms => rest.push { t with due := clock + ms, seq := h.nextTimer }
    | none => rest
  set { h with clock, timers, nextTimer := h.nextTimer + 1 }
  return some t

/-- Run `m`, then the event loop until no referenced macrotask is left (each microtask and
macrotask is a step of `Heap.steps`). An exception from `m` is rethrown after the loop. -/
def runLoop (d : Dispatch) (m : JS α) : JS α := do
  let (r, log) ← capture m
  let mut pool ← drainJobs d log
  for _ in [0:loopBound] do
    for fn in ← idleExits do
      let (res, log) ← capture <| haltable (m := do
        try discard (callVal d fn .undef #[]) catch
          | .throw e => modify fun h => { h with uncaught := h.uncaught.push e }
          | other => throw other) fun _ => pure ()
      if let .error e := res then throw e
      pool ← drainJobs d (pool ++ log)
    match ← nextTask with
    | none => break
    | some t =>
      tick
      let (res, log) ← capture <| haltable (m := do
        try discard (callVal d t.fn .undef t.args) catch
          | .throw e => routeUncaught d t.inst e
          | other => throw other) fun _ => pure ()
      if let .error e := res then throw e
      pool ← drainJobs d (pool ++ log)
  match r with
  | .ok a => return a
  | .error e => throw e
where
  loopBound := 100000000
  discard {β} (m : JS β) : JS Unit := do let _ ← m

end JsLean
