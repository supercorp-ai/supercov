import Lean.Data.Json
import PyLean
import Generated.Package
/-!
# The translated h11 against recorded CPython runs

Each line of the recording (see `Conform/h11/record.py`) names a driver of `h11conform`, its
arguments, CPython's result, and the regular-expression calls h11 made. The translated package
runs the same driver on the same arguments; `re` is untranslated code, answered from the
recorded calls (a call that was not recorded is outside the model). The verdict per case:
`agree`, `differ` (with both values), or `unsup` (with the reason).
-/
open Lean PyLean

namespace H11Conform

def latin1 (s : String) : Bytes := Bytes.ofLatin1 s

partial def ofJson (j : Json) : HeapM Val := do
  match j with
  | .null => return .none
  | .bool b => return .bool b
  | .num n => if n.exponent == 0 then return .int n.mantissa else unsup "a non-integer number"
  | .str s => return .str s
  | .arr xs => newList (← xs.mapM ofJson)
  | .obj _ =>
    if let .ok s := j.getObjValAs? String "b" then return .bytes (latin1 s)
    if let .ok s := j.getObjValAs? String "ba" then return ← alloc (.bytearray (latin1 s))
    if let .ok (.arr xs) := j.getObjVal? "t" then return .tuple (← xs.mapM ofJson)
    unsup "an unknown JSON encoding"

partial def toJsonV (v : Val) : HeapM Json := do
  match v with
  | .none => return .null
  | .bool b => return .bool b
  | .int i => return .num (JsonNumber.fromInt i)
  | .str s => return .str s
  | .bytes b => return Json.mkObj [("b", .str (Bytes.toLatin1 b))]
  | .tuple xs => return Json.mkObj [("t", .arr (← xs.mapM toJsonV))]
  | .ref a =>
    match ← load a with
    | .list xs => return .arr (← xs.mapM toJsonV)
    | .bytearray b => return Json.mkObj [("ba", .str (Bytes.toLatin1 b))]
    | _ => unsup "printing an object"
  | _ => unsup "printing a value"

structure ReCall where
  pat : String
  m : String
  data : String
  args : Json
  res : Json
  deriving Inhabited

def parseRe (j : Json) : Array ReCall :=
  match j.getObjVal? "re" with
  | .ok (.arr xs) => xs.filterMap fun r =>
    match r.getObjValAs? String "pat", r.getObjValAs? String "m", r.getObjValAs? String "data" with
    | .ok p, .ok m, .ok d => some { pat := p, m, data := d, args := (r.getObjVal? "args").toOption.getD (.arr #[]),
                                     res := (r.getObjVal? "res").toOption.getD .null }
    | _, _, _ => none
  | _ => #[]

def tagOf (v : Val) (pre : String) : HeapM String := do
  match v with
  | .ref a =>
    match ← load a with
    | .extObj t => if t.startsWith pre then return (t.drop pre.length).toString else unsup "an untranslated object"
    | _ => unsup "a regex method on a non-regex"
  | _ => unsup "a regex method on a non-regex"

/-- `re`, answered from the recorded calls. -/
def mkExt (calls : Array ReCall) : Ext := fun name args _kw => do
  match name with
  | "re.compile" =>
    match args[0]? with
    | some (Val.bytes b) => alloc (.extObj ("re:" ++ Bytes.toLatin1 b))
    | some (Val.str s) => alloc (.extObj ("re:" ++ s))
    | _ => unsup "re.compile argument"
  | "fullmatch" | "match" | "search" =>
    let pat ← tagOf (args[0]?.getD .none) "re:"
    let some data ← bytesOf? (args[1]?.getD .none) | unsup "regex subject"
    let extra : Array Json ← (args.extract 2 args.size).mapM fun a => match a with
      | .int i => pure (Json.num (JsonNumber.fromInt i))
      | _ => unsup "regex argument"
    let key := Bytes.toLatin1 data
    match calls.findIdx? (fun c => c.pat == pat && c.m == name && c.data == key && c.args == Json.arr extra) with
    | none => unsup s!"an unrecorded regex call ({name})"
    | some i =>
      match calls[i]!.res with
      | Json.null => return .none
      | _ => alloc (.extObj s!"m:{i}")
  | "groupdict" | "end" | "start" | "span" =>
    let i := (← tagOf (args[0]?.getD .none) "m:").toNat!
    let res := calls[i]!.res
    let span : Array Int := match res.getObjVal? "span" with
      | .ok (.arr #[.num a, .num b]) => #[a.mantissa, b.mantissa]
      | _ => #[0, 0]
    match name with
    | "groupdict" =>
      match res.getObjVal? "gd" with
      | .ok (.arr kvs) =>
        let mut es := #[]
        for kv in kvs do
          match kv with
          | .arr #[.str k, v] => es := es.push (Val.str k, ← ofJson v)
          | _ => unsup "groupdict record"
        newDict es
      | _ => unsup "groupdict record"
    | "end" => return .int span[1]!
    | "start" => return .int span[0]!
    | _ => return .tuple #[.int span[0]!, .int span[1]!]
  | _ => unsup s!"call to untranslated {name}"

def fuel : Nat := 400

def check (j : Json) : String × Option String :=
  let fn := (j.getObjValAs? String "fn").toOption.getD ""
  let args := match j.getObjVal? "args" with | .ok (.arr xs) => xs | _ => #[]
  let expected := (j.getObjVal? "result").toOption.getD .null
  let prog : PY Json := do
    let d := Package.dispatch fuel
    let mv ← Package.importModule fuel "h11conform"
    let f ← getAttr d mv fn
    let argv ← args.mapM fun a => (ofJson a : HeapM Val)
    let r ← callV d f argv
    toJsonV r
  match (((prog.run (mkExt (parseRe j))).run).run {}).1 with
  | .ok r =>
    if r == expected then ("agree", none)
    else ("differ", some s!"lean {r.compress}\n    cpython {expected.compress}")
  | .error (.unsup w) => ("unsup", some w)
  | .error .fuel => ("fuel", none)
  | .error (.raise _) => ("differ", some "lean raised an exception the driver did not catch")

end H11Conform

open H11Conform in
def main (args : List String) : IO Unit := do
  let mut tally : Std.HashMap (String × String) Nat := {}
  let mut whys : Std.HashMap String Nat := {}
  let mut shown := 0
  let mut total := 0
  for path in args do
    for line in ← IO.FS.lines path do
      let .ok j := Json.parse line | continue
      let fn := (j.getObjValAs? String "fn").toOption.getD "?"
      let (v, msg) := check j
      total := total + 1
      tally := tally.insert (fn, v) (tally.getD (fn, v) 0 + 1)
      if v == "unsup" then whys := whys.insert (msg.getD "") (whys.getD (msg.getD "") 0 + 1)
      if v == "differ" && shown < 8 then
        shown := shown + 1
        IO.println s!"DIFF {fn} {(j.getObjVal? "args").toOption.getD .null |>.compress |>.take 300}\n    {msg.getD ""}"
  let fns := (tally.toList.map (·.1.1)).eraseDups
  for fn in fns do
    let g := fun v => tally.getD (fn, v) 0
    IO.println s!"{fn}: agree {g "agree"}, differ {g "differ"}, unsup {g "unsup"}, fuel {g "fuel"}"
  let sum := fun v => tally.toList.foldl (fun acc ((_, w), n) => if w == v then acc + n else acc) 0
  IO.println s!"total {total}: agree {sum "agree"}, differ {sum "differ"}, unsup {sum "unsup"}, fuel {sum "fuel"}"
  for (w, n) in (whys.toList.mergeSort (fun a b => a.2 ≥ b.2)).take 15 do
    IO.println s!"  unsup {n} × {w}"
