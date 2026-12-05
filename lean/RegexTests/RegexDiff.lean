import Lean.Data.Json
import JsLean
/-!
Differential driver: reads JSONL cases (see `cases.mjs`), runs each through JsLean's regular
expressions, prints one JSONL result per case in the same encoding `node.mjs` uses.
-/
open Lean JsLean

def q (s : String) : String := Json.compress (.str s)

/-- The canonical text of a value: arrays with extra properties and objects are tagged. -/
partial def enc (fuel : Nat) (v : Val) : JS String := do
  if fuel == 0 then unsup "deep value"
  match v with
  | .undef => return "\"$U\""
  | .null => return "null"
  | .bool b => return if b then "true" else "false"
  | .num f =>
    if f.floor == f && f.abs < 1e15 then
      return toString (if f < 0 then -((-f).toUInt64.toNat : Int) else (f.toUInt64.toNat : Int))
    else unsup "non-integer number"
  | .str s => return Str.toString (jsonQuote s)
  | .ext n => unsup s!"ext {n}"
  | .ref a =>
    let o ← load a
    match o.kind with
    | .array =>
      let elems ← (arrayElems o).mapM (enc (fuel - 1))
      let extra := o.props.filter fun (k, _) => !k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57)
      let arr := "[" ++ ",".intercalate elems.toList ++ "]"
      if extra.isEmpty then return arr
      let ps ← extra.mapM fun (k, x) => do return q k.toString ++ ":" ++ (← enc (fuel - 1) x)
      return "{\"a\":" ++ arr ++ ",\"p\":{" ++ ",".intercalate ps.toList ++ "}}"
    | .plain =>
      let ps ← o.props.mapM fun (k, x) => do return q k.toString ++ ":" ++ (← enc (fuel - 1) x)
      return "{\"o\":{" ++ ",".intercalate ps.toList ++ "}}"
    | .error n => return "{\"throw\":" ++ q n.toString ++ "}"
    | _ => unsup "printing a built-in object"

/-- Replacer callbacks by id: 0 lists its arguments, 1 returns undefined, 2 the match length. -/
partial def fmtArg (v : Val) : JS Str := do
  match v with
  | .undef => return Str.ofString "<u>"
  | .str s => return Str.ofString "<s:" ++ s ++ Str.ofString ">"
  | .num _ => return Str.ofString "<n:" ++ (← toStr v) ++ Str.ofString ">"
  | .ref a =>
    let o ← load a
    let mut out := Str.ofString "<o:"
    let mut first := true
    for (k, x) in o.props do
      if !first then out := out.push 44
      first := false
      out := out ++ k ++ Str.ofString "=" ++ (← fmtArg x)
    return out ++ Str.ofString ">"
  | _ => unsup "callback argument"

def dispatch : Dispatch := fun fid _this _cap args => do
  match fid with
  | 0 => do
    let mut out : Str := #[]
    for a in args do out := out ++ (← fmtArg a)
    return .str out
  | 1 => return .undef
  | _ => match args[0]? with
    | some (Val.str s) => return .num s.size.toFloat
    | _ => unsup "callback 2"

def strOfJson (j : Json) : Str :=
  match j with
  | .arr xs => xs.map fun x => match x with | .num n => n.toFloat.toUInt16 | _ => 0
  | _ => #[]

def runCase (j : Json) : JS String := do
  let get := fun (k : String) => (j.getObjVal? k).toOption.getD .null
  let op := (j.getObjValAs? String "op").toOption.getD ""
  let p := (j.getObjValAs? String "p").toOption.getD ""
  let f := (j.getObjValAs? String "f").toOption.getD ""
  let s := strOfJson (get "s")
  let n := (j.getObjValAs? Nat "n").toOption.getD 1
  let reV ← tryCatch (regexNew p f) fun e => match e with
    | .throw v => return v
    | e => throw e
  let .ref re := reV | unsup "?"
  if !((← load re).kind matches .regex ..) then return ← enc 10 reV
  match get "li" with
  | .num x => putProp reV (Str.ofString "lastIndex") (.num x.toFloat)
  | _ => pure ()
  let o ← load re
  let li := fun () => getProp reV (Str.ofString "lastIndex")
  let catchT := fun (m : JS Val) => tryCatch m fun e => match e with
    | .throw v => return v
    | e => throw e
  let out ← match op with
    | "new" => do
      let mut xs := #[]
      for g in ["source", "flags", "global", "ignoreCase", "multiline", "dotAll", "unicode", "sticky", "hasIndices"] do
        xs := xs.push (← regexMethod dispatch re o g #[])
      xs := xs.push (← li ())
      xs := xs.push (← regexMethod dispatch re o "toString" #[])
      newArray xs
    | "exec" | "test" => do
      let mut xs := #[]
      for _ in [0:n] do
        xs := xs.push (← catchT (callMethod dispatch reV op #[.str s]))
        xs := xs.push (← li ())
      newArray xs
    | "replace" | "replaceAll" => do
      let rv ← match get "r" with
        | .arr _ => pure (Val.str (strOfJson (get "r")))
        | .num k => newClosure k.toFloat.toUInt64.toNat #[]
        | _ => pure .undef
      newArray #[← catchT (callMethod dispatch (.str s) op #[reV, rv]), ← li ()]
    | "split" => do
      let lim ← match get "lim" with
        | .num k => pure (Val.num k.toFloat)
        | _ => pure .undef
      newArray #[← catchT (callMethod dispatch (.str s) op #[reV, lim]), ← li ()]
    | _ => do newArray #[← catchT (callMethod dispatch (.str s) op #[reV]), ← li ()]
  enc 20 out

def main (args : List String) : IO Unit := do
  let stdout ← IO.getStdout
  for path in args do
    for line in ← IO.FS.lines path do
      if line.isEmpty then continue
      match Json.parse line with
      | .error e => stdout.putStrLn ("{\"bad\":" ++ q e ++ "}")
      | .ok j =>
        let id := (j.getObjVal? "id").toOption.getD .null
        let ext : Ext := fun name _ _ h => (.error (.unsup s!"call to {name}"), h)
        let r := match runJS ext (runCase j) with
          | .ok (t, _) => "\"r\":" ++ t
          | .error (.unsup w) => "\"unsup\":" ++ q w
          | .error .fuel => "\"unsup\":\"fuel\""
          | .error (.throw _) => "\"unsup\":\"uncaught\""
        stdout.putStrLn ("{\"id\":" ++ id.compress ++ "," ++ r ++ "}")
