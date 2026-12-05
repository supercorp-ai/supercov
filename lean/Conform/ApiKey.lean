import Lean.Data.Json
import JsLean
import Generated.M_src_lib_apiKey
/-! The mechanically translated `apiKeysOf` against recorded calls of the real one. -/
open Lean JsLean

def field (j : Json) (k : String) : Json := (j.getObjVal? k).toOption.getD .null
def flag (j : Json) (k : String) : Bool := (j.getObjValAs? Bool k).toOption.getD false

def check (j : Json) : String × Option String := Id.run do
  let argv := field j "argv"
  let env := field j "env"
  let mut a : List (String × Json) := []
  if flag j "hasApiKey" then a := a ++ [("apiKey", field argv "apiKey")]
  if flag j "hasFile" then a := a ++ [("apiKeyFile", field argv "apiKeyFile")]
  match field argv "outputTransport" with
  | .null => pure ()
  | t => a := a ++ [("outputTransport", t)]
  let mut e : List (String × Json) := []
  if flag j "hasEnvKey" then e := e ++ [("SUPERGATEWAY_API_KEY", field env "SUPERGATEWAY_API_KEY")]
  if flag j "hasEnvFile" then e := e ++ [("SUPERGATEWAY_API_KEY_FILE", field env "SUPERGATEWAY_API_KEY_FILE")]
  let reads : List (String × Json) := match field j "reads" with
    | .arr rs => rs.toList.filterMap fun r => match r with
      | .arr #[.str p, c] => some (p, c)
      | _ => none
    | _ => []
  let ext : Ext := fun name _this args h =>
    if name == "harness:readFile" then
      match args[0]? with
      | some (Val.str p) =>
        match reads.lookup p.toString with
        | some (.str c) => (.ok (.str (Str.ofString c)), h)
        | some err => extThrow h "Error" ((err.getObjValAs? String "error").toOption.getD "?")
        | none => (.error (.unsup "unrecorded read"), h)
      | _ => (.error (.unsup "readFile argument"), h)
    else (.error (.unsup s!"call to {name}"), h)
  let run := callExport M_src_lib_apiKey.init M_src_lib_apiKey.dispatch M_src_lib_apiKey.exports 100000
    "apiKeysOf" (do return #[← ofJson (Json.mkObj a), ← ofJson (Json.mkObj e), .ext "harness:readFile"])
  match runJS ext (do toJson 50 (← run)) with
  | .ok (r, _) => if r == field j "result" then ("agree", none) else ("differ", some s!"lean {r.compress} recorded {(field j "result").compress}")
  | .error (.unsup w) => ("outside", some w)
  | .error .fuel => ("fuel", none)
  | .error (.throw _) => ("differ", some "lean threw")

def main (args : List String) : IO Unit := do
  let mut tally : Std.HashMap String Nat := {}
  let mut shown := 0
  let mut whys : Std.HashMap String Nat := {}
  for path in args do
    for line in ← IO.FS.lines path do
      let .ok j := Json.parse line | continue
      if (j.getObjValAs? String "fn").toOption != some "apiKeysOf" then continue
      let (v, msg) := check j
      tally := tally.insert v (tally.getD v 0 + 1)
      if v == "outside" then whys := whys.insert (msg.getD "") (whys.getD (msg.getD "") 0 + 1)
      if v == "differ" && shown < 5 then
        shown := shown + 1
        IO.println s!"  DIFF {msg.getD ""} :: {line.take 200}"
  IO.println s!"apiKeysOf: {tally.toList}"
  for (w, n) in whys.toList do IO.println s!"  outside: {n} × {w}"
