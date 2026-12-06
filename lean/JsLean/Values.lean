import Lean.Data.Json
import JsLean.Ops
import JsLean.Platform
/-!
# Recorded values (Supercov capture format, version 1)

`ofV` rebuilds a recorded value on the heap; `toV` writes a value back in the same format, so two
runs (old and new Lean, or Lean and the recording) compare as JSON.
-/
namespace JsLean
open Lean

def tag (j : Json) : Option String := (j.getObjValAs? String "$").toOption

/-- Rebuild a recorded value. Shared objects (`"id"` / `{"$":"ref"}`) map to the same address. -/
partial def ofV (j : Json) : StateT (Array (Nat × Val)) JS Val := do
  let remember (v : Val) : StateT (Array (Nat × Val)) JS Val := do
    if let .ok id := j.getObjValAs? Nat "id" then modify (·.push (id, v))
    return v
  match j with
  | .null => return .null
  | .bool b => return .bool b
  | .num n => return .num n.toFloat
  | .str s => return .str (Str.ofString s)
  | .arr xs => do
    let a ← alloc { kind := .array, props := #[] }
    for h : i in [0:xs.size] do
      let v ← ofV xs[i]
      let o ← load a
      store a { o with props := o.props.push (keyOfNat i, v) }
    return .ref a
  | .obj _ =>
    match tag j with
    | some "undefined" => return .undef
    | some "num" => match (j.getObjValAs? String "v").toOption with
      | some "NaN" => return .num (0.0 / 0.0)
      | some "Infinity" => return .num (1.0 / 0.0)
      | some "-Infinity" => return .num (-1.0 / 0.0)
      | _ => unsup "-0 or an unknown number"
    | some "object" => do
      let a ← alloc { kind := .plain, props := #[] }
      let v ← remember (.ref a)
      if let .ok (.arr ps) := j.getObjVal? "props" then
        for p in ps do
          if let .arr #[.str k, x] := p then
            let xv ← ofV x
            let o ← load a
            store a { o with props := o.props.push (Str.ofString k, xv) }
      return v
    | some "error" => do
      let name := (j.getObjValAs? String "name").toOption.getD "Error"
      let msg := (j.getObjValAs? String "message").toOption.getD ""
      remember (.ref (← alloc { kind := .error (Str.ofString name), props := #[(Str.ofString "message", .str (Str.ofString msg))] }))
    | some "map" => do
      let mut es := #[]
      if let .ok (.arr xs) := j.getObjVal? "entries" then
        for e in xs do if let .arr #[k, x] := e then es := es.push (← ofV k, ← ofV x)
      remember (.ref (← alloc { kind := .map es, props := #[] }))
    | some "set" => do
      let mut es := #[]
      if let .ok (.arr xs) := j.getObjVal? "items" then for x in xs do es := es.push (← ofV x)
      remember (.ref (← alloc { kind := .set es, props := #[] }))
    | some "regexp" => do
      let src := (j.getObjValAs? String "source").toOption.getD ""
      let fl := (j.getObjValAs? String "flags").toOption.getD ""
      remember (← regexNew src fl)
    | some "array" => do
      -- A shared or cyclic array: its items, under the id later references use.
      let a ← alloc { kind := .array, props := #[] }
      let v ← remember (.ref a)
      if let .ok (.arr xs) := j.getObjVal? "items" then
        for h : i in [0:xs.size] do
          let x ← ofV xs[i]
          let o ← load a
          store a { o with props := o.props.push (keyOfNat i, x) }
      return v
    | some "bytes" => do
      -- A Buffer: rebuilt through the platform model of `Buffer.from(base64, "base64")`.
      let b64 := (j.getObjValAs? String "b64").toOption.getD ""
      match Node.platformCall? "global:Buffer.from" .undef #[.str (Str.ofString b64), .str (Str.ofString "base64")] with
      | some mk => remember (← mk)
      | none => unsup "recorded bytes"
    | some "host" =>
      -- An object of untranslated code (a socket, a server, a URL): calls on it are recorded effects
      -- under its callee name (`host#3.write`).
      return .ext ((j.getObjValAs? String "callee").toOption.getD s!"host#{(j.getObjValAs? Nat "id").toOption.getD 0}")
    | some "ext" => return .ext ((j.getObjValAs? String "name").toOption.getD "?")
    | some "class" => do
      -- An instance of a class the recording names (the module namespace for top-level calls):
      -- its own data properties; the class itself is not rebuilt.
      let a ← alloc { kind := .plain, props := #[] }
      let v ← remember (.ref a)
      if let .ok (.arr ps) := j.getObjVal? "props" then
        for p in ps do
          if let .arr #[.str k, x] := p then
            let xv ← ofV x
            let o ← load a
            store a { o with props := o.props.push (Str.ofString k, xv) }
      return v
    | some "fn" =>
      -- Untranslated functions carry the name their calls are recorded under.
      match (j.getObjValAs? String "callee").toOption with
      | some c => return .ext c
      | none => return .ext s!"fn#{(j.getObjValAs? Nat "id").toOption.getD 0}"
    | some "ref" => do
      let id := (j.getObjValAs? Nat "id").toOption.getD 0
      match (← get).find? (·.1 == id) with
      | some (_, v) => return v
      | none => unsup "reference to an unseen object"
    | some t => unsup s!"recorded value {t}"
    | none => unsup "untagged object"

def numV (f : Float) : Json :=
  if f.isNaN then Json.mkObj [("$", "num"), ("v", "NaN")]
  else if f.isInf then Json.mkObj [("$", "num"), ("v", if f > 0 then "Infinity" else "-Infinity")]
  else if f.floor == f && f.abs < maxSafe then
    .num (JsonNumber.fromInt (if f < 0 then -((-f).toUInt64.toNat : Int) else f.toUInt64.toNat))
  else Json.mkObj [("$", "num"), ("bits", .num (JsonNumber.fromNat f.toBits.toNat))]

/-- Write a value in the capture format. Objects seen before are `{"$":"ref","n":k}` (the k-th
object written), and past `maxNodes` objects the rest is `{"$":"cut"}`, so shared and cyclic
structures print in linear size. -/
partial def toVS (depth : Nat) (v : Val) : StateT (Std.HashMap Nat Nat) JS Json := do
  let maxNodes := 5000
  if depth == 0 then return Json.mkObj [("$", "cut")]
  match v with
  | .undef => return Json.mkObj [("$", "undefined")]
  | .null => return .null
  | .bool b => return .bool b
  | .num f => return numV f
  | .str s => return .str s.toString
  | .ext n => return Json.mkObj [("$", "ext"), ("name", .str n)]
  | .ref a =>
    let seen ← get
    if let some k := seen[a]? then return Json.mkObj [("$", "ref"), ("n", .num k)]
    if seen.size ≥ maxNodes then return Json.mkObj [("$", "cut")]
    set (seen.insert a seen.size)
    let o ← load a
    match o.kind with
    | .array => return .arr (← (arrayElems o).mapM (toVS (depth - 1)))
    | .plain => return Json.mkObj [("$", "object"), ("props", .arr (← o.props.mapM fun (k, x) => do
        return .arr #[.str k.toString, ← toVS (depth - 1) x]))]
    | .error n =>
      let msg ← getProp v (Str.ofString "message")
      return Json.mkObj [("$", "error"), ("name", .str n.toString), ("message", ← toVS (depth - 1) msg)]
    | .map es => return Json.mkObj [("$", "map"), ("entries", .arr (← es.mapM fun (k, x) => do
        return .arr #[← toVS (depth - 1) k, ← toVS (depth - 1) x]))]
    | .set es => return Json.mkObj [("$", "set"), ("items", .arr (← es.mapM (toVS (depth - 1))))]
    | .regex s f => return Json.mkObj [("$", "regexp"), ("source", .str s), ("flags", .str f)]
    -- Function ids are positions in a translation; they change between revisions.
    | .closure _ _ => return Json.mkObj [("$", "fn")]
    | .cell => return Json.mkObj [("$", "cell")]
    | .promise _ _ => return Json.mkObj [("$", "promise")]
    | .native n _ => return Json.mkObj [("$", "fn"), ("native", .str n)]
    | .classCtor .. => return Json.mkObj [("$", "fn"), ("class", .bool true)]

def toV (depth : Nat) (v : Val) : JS Json := do
  let (j, _) ← (toVS depth v).run {}
  return j

/-! ## Answering untranslated calls from a recording -/

/-- Run `m` against `h`, answering untranslated calls with `ext`. -/
def runWith (ext : Ext) (h : Heap) (m : JS α) : Except Abrupt α × Heap := ((m.run ext).run).run h

def noExt : Ext := fun _ _ _ h => (.error (.unsup "nested call"), h)

/-- Recorded effect calls, answered per callee in order: the k-th untranslated call to `name` gets
the recorded result (or throw) of the k-th recorded call to `name`. Calls the library computes
itself (recorded too, as calls to globals) are simply never asked for. A call the recording has
no k-th entry for is outside the recording. -/
def replayExt (effects : Array Json) (env : Json := .null) : Ext := fun name _this _args h =>
  -- Facts about the recorded process (`process.platform`, `process.env`), from its environment record.
  if name.startsWith "env:" then
    -- The longest recorded key the name starts with (`process.env` for `process.env.HOME`),
    -- then the rest of the path through that value's fields.
    let path := (name.drop 4).toString
    let values := match env.getObjVal? "values" with | .ok (.obj kvs) => kvs.toArray.toList | _ => []
    let best := values.foldl (fun acc (k, v) =>
      if (path == k || path.startsWith (k ++ ".")) && (acc.map (·.1.length)).getD 0 < k.length then some (k, v) else acc) none
    let found := best.bind fun (k, v) =>
      ((path.drop k.length).toString.splitOn ".").filter (· != "") |>.foldl
        (fun o field => o.bind fun j => (j.getObjVal? field).toOption) (some v)
    match found with
    | some v =>
      match runWith noExt h ((ofV v).run #[]) with
      | (.ok (x, _), h') => (.ok x, h')
      | (.error err, h') => (.error err, h')
    | none =>
      -- A variable the environment does not have reads as undefined; anything else is unknown.
      if best.map (·.1) == some "process.env" then (.ok .undef, h)
      else (.error (.unsup s!"{name} not in the recording's environment"), h)
  else
  -- Object 0 of the heap counts the calls answered so far, per callee.
  let counters := match h.objs[0]? with | some o => o.props | none => #[]
  let key := Str.ofString name
  let k := match counters.find? (·.1 == key) with
    | some (_, Val.num f) => f.toUInt64.toNat
    | _ => 0
  let matching := effects.filter fun e => (Json.getObjValAs? e String "callee").toOption == some name
  match matching[k]? with
  | none => (.error (.unsup s!"call to {name} not in the recording"), h)
  | some e =>
    let counters := match counters.findIdx? (·.1 == key) with
      | some i => counters.set! i (key, .num (k + 1).toFloat)
      | none => counters.push (key, .num 1)
    let h := { h with objs := h.objs.set! 0 { kind := .cell, props := counters } }
    match Json.getObjVal? e "result", Json.getObjVal? e "throw" with
    | .ok r, _ =>
      match runWith noExt h ((ofV r).run #[]) with
      | (.ok (v, _), h') => (.ok v, h')
      | (.error err, h') => (.error err, h')
    | _, .ok t =>
      match runWith noExt h ((ofV t).run #[]) with
      | (.ok (v, _), h') => (.error (.throw v), h')
      | (.error err, h') => (.error err, h')
    | _, _ => (.error (.unsup "effect without a result"), h)

/-- Run `m` with a fresh heap whose first object is the replay counter. -/
def runReplay (effects : Array Json) (m : JS α) (env : Json := .null) : Except Abrupt α × Heap :=
  runWith (replayExt effects env) { objs := #[{ kind := .cell, props := #[] }] } m

end JsLean
