import JsLean


open Lean JsLean in
/-- JSON text with object keys in insertion order (as `JSON.stringify`; `Lean.Json` sorts them). -/
partial def showVal (v : Val) : JS String := do
  match v with
  | .ref a =>
    let o ← load a
    match o.kind with
    | .array => return "[" ++ ",".intercalate (← (arrayElems o).toList.mapM showVal) ++ "]"
    | .plain => return "{" ++ ",".intercalate (← o.props.toList.mapM fun (k, x) => do
        return (Json.str k.toString).compress ++ ":" ++ (← showVal x)) ++ "}"
    | _ => return (← toJson 64 v).compress
  | .num f => if f.isNaN || f.isInf then return "null" else return (← toStr v).toString
  | _ => return (← toJson 64 v).compress

open Lean JsLean in
/-- How `main` ended, as the Node runner prints it. -/
def endEntry (r : Except Abrupt Val) : JS Json := do
  match r with
  | .ok v =>
    let isP ← match v with
      | .ref a => do pure ((← load a).kind matches .promise ..)
      | _ => pure false
    if isP then return Json.arr #["returned", "promise"]
    return Json.arr #["returned", ← toJson 64 v]
  | .error (.throw e) =>
    match e with
    | .ref a =>
      match (← load a).kind with
      | .error n => return Json.arr #["threw", .str s!"{n.toString}: {(← toStr (← getProp e (Str.ofString "message"))).toString}"]
      | _ => return Json.arr #["threw", ← toJson 64 e]
    | _ => return Json.arr #["threw", ← toJson 64 e]
  | .error other => throw other

open Lean JsLean in
/-- A linked program run from its deep IR: `lean --run Tests/DeepLinked.lean <Program.lean> <IR dir> <entry>`. -/
def main (args : List String) : IO Unit := do
  let [prog, dir, entry] := args | IO.println "usage: DeepLinked <Program.lean> <IR dir> <entry module path>"
  let L ← Deep.loadProgram prog dir
  -- Environment facts, as Main.lean.in answers them.
  let platform := if System.Platform.isOSX then "darwin" else if System.Platform.isWindows then "win32" else "linux"
  let cwd := (← IO.currentDir).toString
  let mut env : Array (String × String) := #[]
  for k in ["HOME", "SUPERCOV_SURELY_UNSET_VAR"] do
    if let some v ← IO.getEnv k then env := env.push (k, v)
  let ext : Ext := fun name _ _ h =>
    let s (x : String) := Val.str (Str.ofString x)
    match name with
    | "env:process.platform" => (.ok (s platform), h)
    | "env:process.cwd()" => (.ok (s cwd), h)
    | _ =>
      if name.startsWith "env:process.env." then
        let k := (name.drop 16).toString
        (.ok ((env.find? (·.1 == k)).map (s ·.2) |>.getD .undef), h)
      else (.error (.unsup s!"call to {name}"), h)
  let run : JS String := do
    let log ← newArray #[]
    let r ← try
        pure (Except.ok (← runJobs (L.progDispatch 100000 100000) 100000 (L.callExport 100000 100000 entry "main" .undef #[log])))
      catch e => pure (Except.error e)
    let entry ← endEntry r
    let body ← showVal log
    return (body.dropEnd 1).toString ++ (if body == "[]" then "" else ",") ++ entry.compress ++ "]"
  match runJS ext run with
  | .ok (j, _) => IO.println j
  | .error (.unsup w) => IO.println s!"OUTSIDE {w}"
  | .error .fuel => IO.println "FUEL"
  | .error (.throw _) => IO.println "LEAN THREW"
