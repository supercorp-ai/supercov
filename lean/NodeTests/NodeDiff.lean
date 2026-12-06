import Lean.Data.Json
import JsLean
import JsLean.Node
/-!
Differential driver for the Node platform models: each JSONL case is a list of steps (`call` by
translator name, `method` on an earlier result, `get` of a property). Prints one JSONL line of
encoded step results per case, in the encoding `node-ref.mjs` uses.
-/
open Lean JsLean JsLean.Node

def q (s : String) : String := Json.compress (.str s)
def qs (s : Str) : String := Str.toString (jsonQuote s)

def hex64 (n : UInt64) : String :=
  let h := String.ofList (Nat.toDigits 16 n.toNat)
  String.ofList (List.replicate (16 - h.length) '0') ++ h

def hexBytes (b : Bytes) : String := Str.toString (hexEncode b)

partial def enc (fuel : Nat) (v : Val) : JS String := do
  if fuel == 0 then unsup "deep value"
  match v with
  | .undef => return "\"$U\""
  | .null => return "null"
  | .bool b => return if b then "true" else "false"
  | .num f => return if f.isNaN then "{\"f\":\"nan\"}" else "{\"f\":\"" ++ hex64 f.toBits ++ "\"}"
  | .str s => return qs s
  | .ext n => unsup s!"ext {n}"
  | .ref a =>
    let o ← load a
    if let some (cls, d) := isHost o then
      match cls, d with
      | "Buffer", #[.str s] => return "{\"buf\":\"" ++ hexBytes (bytesOfStr s) ++ "\"}"
      | "Uint8Array", #[.str s] => return "{\"u8\":\"" ++ hexBytes (bytesOfStr s) ++ "\"}"
      | "URL", _ => return "{\"url\":" ++ qs (← toStrN v) ++ "}"
      | "URLSearchParams", _ =>
        match platformMethod? a o "toString" #[] with
        | some m => return "{\"usp\":" ++ (← enc fuel (← m)) ++ "}"
        | none => unsup "?"
      | "Hash", _ => return "{\"hash\":1}"
      | "BlockList", _ => return "{\"bl\":1}"
      | "TextEncoder", _ => return "{\"te\":1}"
      | "TextDecoder", _ => return "{\"td\":1}"
      | _, _ => unsup s!"printing {cls}"
    match o.kind with
    | .array => return "[" ++ ",".intercalate (← (arrayElems o).mapM (enc (fuel - 1))).toList ++ "]"
    | .plain =>
      let ps ← o.props.mapM fun (k, x) => do return qs k ++ ":" ++ (← enc (fuel - 1) x)
      return "{\"o\":{" ++ ",".intercalate ps.toList ++ "}}"
    | .error n =>
      let code ← match o.props.find? (·.1 == Str.ofString "code") with
        | some (_, .str c) => pure (qs c)
        | _ => pure "null"
      return "{\"throw\":" ++ qs n ++ ",\"code\":" ++ code ++ "}"
    | _ => unsup "printing a built-in object"

partial def ofJ (slots : Array Val) (j : Json) : JS Val := do
  match j with
  | .null => return .null
  | .bool b => return .bool b
  | .num n => return .num n.toFloat
  | .str s => return .str (Str.ofString s)
  | .arr xs => newArray (← xs.mapM (ofJ slots))
  | .obj _ =>
    if let .ok (.arr us) := j.getObjVal? "$s" then
      return .str (us.map fun u => match u with | .num n => n.toFloat.toUInt16 | _ => 0)
    if let .ok k := j.getObjValAs? Nat "$slot" then return slots[k]!
    if let .ok _ := j.getObjVal? "$u" then return .undef
    if let .ok b := j.getObjValAs? String "$f" then
      return .num (Float.ofBits (b.foldl (fun a c => a * 16 + (Regex.hexVal c.toNat).toUInt64) 0))
    if let .ok (.arr kvs) := j.getObjVal? "$o" then
      let mut ps := #[]
      for kv in kvs do
        let .arr #[.str k, v] := kv | unsup "argument form"
        ps := ps.push (Str.ofString k, ← ofJ slots v)
      return .ref (← alloc { kind := .plain, props := ps })
    unsup "argument form"

def catchT (m : JS Val) : JS Val := tryCatch m fun e => match e with
  | .throw v => return v
  | e => throw e

def runStep (slots : Array Val) (st : Json) : JS Val := do
  let .arr xs := st | unsup "step"
  let s := fun (i : Nat) => match xs[i]? with | some (.str x) => x | _ => ""
  let args ← match xs.back? with
    | some (.arr as) => as.mapM (ofJ slots)
    | _ => pure #[]
  match s 0 with
  | "call" =>
    match platformCall? (s 1) .undef args with
    | some m => catchT m
    | none => unsup s!"not modelled: {s 1}"
  | "method" =>
    let recv := match xs[1]? with | some (.num n) => slots[n.toFloat.toUInt64.toNat]! | _ => .undef
    match recv with
    | .ref a =>
      let o ← load a
      match platformMethod? a o (s 2) args with
      | some m => catchT m
      | none => unsup s!"method {s 2}"
    | .num x =>
      match numberMethod? x (s 2) args with
      | some m => catchT m
      | none => unsup s!"number method {s 2}"
    | _ => unsup "method receiver"
  | "value" =>
    match platformValue? (s 1) with
    | some v => return v
    | none => unsup s!"value not modelled: {s 1}"
  | "get" =>
    let recv := match xs[1]? with | some (.num n) => slots[n.toFloat.toUInt64.toNat]! | _ => .undef
    match recv with
    | .ref a =>
      let o ← load a
      match platformGet? a o (Str.ofString (s 2)) with
      | some m => catchT m
      | none =>
        if isHost o |>.isSome then unsup s!"property {s 2}"
        -- a step after a throw reads the error: absent properties are undefined, as in Node
        else if (o.kind matches .error _) && (o.props.find? (·.1 == Str.ofString (s 2))).isNone then return .undef
        else catchT (getProp recv (Str.ofString (s 2)))
    | _ => unsup "get receiver"
  | _ => unsup "step kind"

def runCase (j : Json) : JS String := do
  let .ok (.arr steps) := j.getObjVal? "steps" | unsup "steps"
  let mut slots : Array Val := #[]
  let mut outs : Array String := #[]
  for st in steps do
    let v ← runStep slots st
    slots := slots.push v
    outs := outs.push (← enc 40 v)
  return "[" ++ ",".intercalate outs.toList ++ "]"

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
