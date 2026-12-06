import JsLean.Values
import JsLean.Promise
/-!
# The test-free check

For a recorded call of an exported function, run the old (base) and the new (head) Lean
translation of its module on the recorded arguments, answering untranslated calls from the
recording, and compare:

- `same`: both agree (and the old one agrees with the recording);
- `changed`: the new code behaves differently on a real input — a bug or an intended change;
- `outside`: the new code makes a call the recording cannot answer, or uses something the
  library does not model, so only a real run can tell;
- `model`: the old translation disagrees with the recording itself, so the Lean (library or
  translator) is wrong there and the result says nothing about the change.
-/
namespace JsLean
open Lean

structure ModuleFns where
  init : Nat → JS (Array Val)
  dispatch : Nat → Array Val → Nat → Val → Array Val → Array Val → JS Val
  exports : List (String × (Nat ⊕ Nat))

inductive Outcome where
  | ret (v : Json)
  | thrw (v : Json)
  | outside (why : String)
  deriving BEq, Inhabited

def Outcome.toJson : Outcome → Json
  | .ret v => Json.mkObj [("result", v)]
  | .thrw v => Json.mkObj [("throw", v)]
  | .outside w => Json.mkObj [("outside", .str w)]

/-- Drop recording-only details (`id`s of shared objects) so values compare structurally. -/
partial def normalize : Json → Json
  | .obj kvs => Json.mkObj ((kvs.toArray.toList.filter (·.1 != "id")).map fun (k, v) => (k, normalize v))
  | .arr xs => .arr (xs.map normalize)
  | j => j

def fuelFor : Nat := 200000

def runCall (m : ModuleFns) (record : Json) : Outcome :=
  let name := (record.getObjValAs? String "export").toOption.getD ""
  let args := match record.getObjVal? "args" with | .ok (.arr xs) => xs | _ => #[]
  let thisJ := (record.getObjVal? "this").toOption.getD .null
  let effects := match record.getObjVal? "effects" with | .ok (.arr xs) => xs | _ => #[]
  let prog : JS Json := do
    let (vals, _) ← (do
        let t ← ofV thisJ
        let xs ← args.mapM ofV
        return (t, xs)).run #[]
    let mod ← m.init fuelFor
    let d := m.dispatch fuelFor mod
    -- Run the call and then the job queue, so async functions settle as they did when recorded.
    let r ← runJobs d 100000 do
      match m.exports.lookup name with
      | some (.inl fid) => d fid vals.1 #[] vals.2
      | some (.inr slot) => do callVal d (← cellGet (mod[slot]!)) vals.1 vals.2
      | none => unsup s!"no export {name}"
    -- A settled promise is recorded as its value (or its rejection, as a throw).
    match r with
    | .ref a =>
      match (← load a).kind with
      | .promise (.fulfilled v) _ => toV 32 v
      | .promise (.rejected v) _ => throw (.throw v)
      | .promise .pending _ => unsup "promise still pending after the job queue"
      | _ => toV 32 r
    | _ => toV 32 r
  match runReplay effects prog with
  | (.ok v, _) => .ret (normalize v)
  | (.error (.throw v), h) =>
    -- print the thrown value against the heap it was thrown in
    match runWith noExt h (toV 32 v) with
    | (.ok j, _) => .thrw (normalize j)
    | (.error _, _) => .thrw (Json.str "<unprintable>")
  | (.error (.unsup w), _) => .outside w
  | (.error .fuel, _) => .outside "fuel"

def recorded (record : Json) : Option Outcome :=
  match record.getObjVal? "result", record.getObjVal? "throw" with
  | .ok r, _ => some (.ret (normalize r))
  | _, .ok t => some (.thrw (normalize t))
  | _, _ => none

/-- Compare thrown values by kind and message only (stack traces and extra props are not modelled). -/
def sameOutcome : Outcome → Outcome → Bool
  | .thrw a, .thrw b =>
    let name := fun (j : Json) => (j.getObjValAs? String "name").toOption
    let msg := fun (j : Json) => (j.getObjVal? "message").toOption
    name a == name b && msg a == msg b
  | a, b => a == b

/-- `againstRecording`: whether the base revision is the one the recording was made at, so the old
translation must reproduce the recorded outcome (otherwise the recording only supplies inputs). -/
def checkRecord (base head : ModuleFns) (record : Json) (againstRecording : Bool := true) : String × Json :=
  let b := runCall base record
  let h := runCall head record
  let rec_ := if againstRecording then recorded record else none
  let verdict :=
    match b, h with
    | .outside _, _ => "model"
    | _, .outside _ => "outside"
    | _, _ =>
      if rec_.isSome && !sameOutcome b rec_.get! then "model"
      else if sameOutcome b h then "same" else "changed"
  (verdict, Json.mkObj [("verdict", .str verdict), ("base", b.toJson), ("head", h.toJson),
    ("recorded", (rec_.map Outcome.toJson).getD .null)])

end JsLean

namespace JsLean
open Lean

/-! ## Calling any recorded module-level function of a linked program -/

/-- How to reach a module's functions in one revision's linked program. -/
structure Target where
  dispatch : Nat → Dispatch
  /-- The function value of the entry `fid` (linking and evaluating what the module needs). -/
  value : Nat → Nat → JS Val
  /-- The module's `functions` table: (name, line, fid). -/
  functions : List (String × Nat × Nat)

/-- The entry a record names: same name, nearest start line (lines move between revisions). -/
def pickFid (fns : List (String × Nat × Nat)) (name : String) (line : Nat) : Option Nat :=
  let dist := fun (l : Nat) => if l ≥ line then l - line else line - l
  (fns.filter (·.1 == name)).foldl (fun best (_, l, f) =>
    match best with
    | some (bl, _) => if dist l < dist bl then some (l, f) else best
    | none => some (l, f)) none |>.map (·.2)

def runTarget (t : Target) (record : Json) (env : Json := .null) : Outcome :=
  let name := (record.getObjValAs? String "fn").toOption.getD ""
  let line := (record.getObjValAs? Nat "line").toOption.getD 0
  let args := match record.getObjVal? "args" with | .ok (.arr xs) => xs | _ => #[]
  let thisJ := (record.getObjVal? "this").toOption.getD .null
  let effects := match record.getObjVal? "effects" with | .ok (.arr xs) => xs | _ => #[]
  let prog : JS Json := do
    let some fid := pickFid t.functions name line | unsup s!"no function {name} near line {line}"
    let (vals, _) ← (do
        let th ← ofV thisJ
        let xs ← args.mapM ofV
        return (th, xs)).run #[]
    let d := t.dispatch fuelFor
    let r ← runJobs d 100000 do
      let f ← t.value fuelFor fid
      if name.endsWith "#constructor" then construct d f vals.2 else callVal d f vals.1 vals.2
    match r with
    | .ref a =>
      match (← load a).kind with
      | .promise (.fulfilled v) _ => toV 32 v
      | .promise (.rejected v) _ => throw (.throw v)
      | .promise .pending _ => unsup "promise still pending after the job queue"
      | _ => toV 32 r
    | _ => toV 32 r
  match runReplay effects prog env with
  | (.ok v, _) => .ret (normalize v)
  | (.error (.throw v), h) =>
    match runWith noExt h (toV 32 v) with
    | (.ok j, _) => .thrw (normalize j)
    | (.error _, _) => .thrw (Json.str "<unprintable>")
  | (.error (.unsup w), _) => .outside w
  | (.error .fuel, _) => .outside "fuel"

def checkTargets (base head : Target) (record : Json) (againstRecording : Bool) (env : Json := .null) : String × Json :=
  let b := runTarget base record env
  let h := runTarget head record env
  let rec_ := if againstRecording then recorded record else none
  let verdict :=
    match b, h with
    | .outside _, _ => "model"
    | _, .outside _ => "outside"
    | _, _ =>
      if rec_.isSome && !sameOutcome b rec_.get! then "model"
      else if sameOutcome b h then "same" else "changed"
  (verdict, Json.mkObj [("verdict", .str verdict), ("base", b.toJson), ("head", h.toJson),
    ("recorded", (rec_.map Outcome.toJson).getD .null)])

end JsLean

namespace JsLean
open Lean

/-! ## Module start-up once, every record from the snapshot -/

/-- The heap after linking and evaluating the module of entry `fid` (with an empty replay counter
at address 0, as `runReplay` expects). `none` when evaluation needs something outside the model. -/
def prepareTarget (t : Target) (fid : Nat) : Option Heap :=
  match runWith noExt { objs := #[{ kind := .cell, props := #[] }] } (t.value fuelFor fid) with
  | (.ok _, h) => some h
  | _ => none

/-- `runTarget`, starting from a prepared heap instead of an empty one. -/
def runTargetFrom (t : Target) (h0 : Heap) (record : Json) (env : Json := .null) : Outcome :=
  let name := (record.getObjValAs? String "fn").toOption.getD ""
  let line := (record.getObjValAs? Nat "line").toOption.getD 0
  let args := match record.getObjVal? "args" with | .ok (.arr xs) => xs | _ => #[]
  let thisJ := (record.getObjVal? "this").toOption.getD .null
  let effects := match record.getObjVal? "effects" with | .ok (.arr xs) => xs | _ => #[]
  let prog : JS Json := do
    let some fid := pickFid t.functions name line | unsup s!"no function {name} near line {line}"
    let (vals, _) ← (do
        let th ← ofV thisJ
        let xs ← args.mapM ofV
        return (th, xs)).run #[]
    let d := t.dispatch fuelFor
    let r ← runJobs d 100000 do
      let f ← t.value fuelFor fid
      if name.endsWith "#constructor" then construct d f vals.2 else callVal d f vals.1 vals.2
    match r with
    | .ref a =>
      match (← load a).kind with
      | .promise (.fulfilled v) _ => toV 32 v
      | .promise (.rejected v) _ => throw (.throw v)
      | .promise .pending _ => unsup "promise still pending after the job queue"
      | _ => toV 32 r
    | _ => toV 32 r
  match runWith (replayExt effects env) { h0 with steps := 2000000 } prog with
  | (.ok v, _) => .ret (normalize v)
  | (.error (.throw v), h) =>
    match runWith noExt h (toV 32 v) with
    | (.ok j, _) => .thrw (normalize j)
    | (.error _, _) => .thrw (Json.str "<unprintable>")
  | (.error (.unsup w), _) => .outside w
  | (.error .fuel, _) => .outside "fuel"

def checkTargetsFrom (base head : Target) (hb hh : Option Heap) (record : Json) (againstRecording : Bool)
    (env : Json := .null) : String × Json :=
  let run := fun (t : Target) (h? : Option Heap) => match h? with
    | some h0 => runTargetFrom t h0 record env
    | none => runTarget t record env
  let b := run base hb
  let h := run head hh
  let rec_ := if againstRecording then recorded record else none
  let verdict :=
    match b, h with
    | .outside _, _ => "model"
    | _, .outside _ => "outside"
    | _, _ =>
      if rec_.isSome && !sameOutcome b rec_.get! then "model"
      else if sameOutcome b h then "same" else "changed"
  (verdict, Json.mkObj [("verdict", .str verdict), ("base", b.toJson), ("head", h.toJson),
    ("recorded", (rec_.map Outcome.toJson).getD .null)])

end JsLean
