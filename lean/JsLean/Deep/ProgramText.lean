import JsLean.Deep.Program
/-!
# The linked program's tables, read from its text

`Program.lean` (the linker's output) is tables over its modules: sizes, module paths, imports,
exports, each module's first function id. They are literals, so they are read here directly
(a few milliseconds) rather than through Lean's parser and environment.
-/
namespace JsLean.Deep.ProgramText

/-- A literal: numbers, strings, names, arrays and lists, tuples, constructor applications. -/
inductive Lit where
  | nat (n : Nat)
  | str (s : String)
  | name (n : String)
  | arr (xs : Array Lit)
  | tup (xs : Array Lit)
  | app (f : String) (args : Array Lit)
  deriving Inhabited

structure Scan where
  cs : Array Char
  i : Nat := 0

abbrev P := StateT Scan (Except String)

def peek : P (Option Char) := do let s ← get; return s.cs[s.i]?
def peekAt (k : Nat) : P (Option Char) := do let s ← get; return s.cs[s.i + k]?
def adv : P Unit := modify fun s => { s with i := s.i + 1 }

partial def ws : P Unit := do
  match ← peek with
  | some c => if c == ' ' || c == '\n' || c == '\t' || c == '\r' then adv; ws else pure ()
  | none => pure ()

def isIdChar (c : Char) : Bool := c.isAlphanum || c == '_' || c == '.' || c == '\'' || c == '!' || c == '?'

partial def ident (acc : String := "") : P String := do
  match ← peek with
  | some c => if isIdChar c then adv; ident (acc.push c) else pure acc
  | none => pure acc

partial def number (acc : Nat := 0) : P Nat := do
  match ← peek with
  | some c => if c.isDigit then adv; number (acc * 10 + (c.toNat - '0'.toNat)) else pure acc
  | none => pure acc

def hexVal (c : Char) : Nat :=
  if c.isDigit then c.toNat - '0'.toNat
  else if 'a' ≤ c && c ≤ 'f' then c.toNat - 'a'.toNat + 10
  else if 'A' ≤ c && c ≤ 'F' then c.toNat - 'A'.toNat + 10 else 0

partial def hexDigits (acc : Nat) (n : Nat) : P Nat := do
  if n == 0 then return acc
  match ← peek with
  | some c => adv; hexDigits (acc * 16 + hexVal c) (n - 1)
  | none => throw "string escape"

partial def braceHex (acc : Nat := 0) : P Nat := do
  match ← peek with
  | some '}' => adv; return acc
  | some c => adv; braceHex (acc * 16 + hexVal c)
  | none => throw "string escape"

/-- A Lean string literal (after its opening quote). -/
partial def strBody (acc : String := "") : P String := do
  match ← peek with
  | none => throw "unterminated string"
  | some '"' => adv; return acc
  | some '\\' =>
    adv
    match ← peek with
    | some 'n' => adv; strBody (acc.push '\n')
    | some 't' => adv; strBody (acc.push '\t')
    | some 'r' => adv; strBody (acc.push '\r')
    | some '"' => adv; strBody (acc.push '"')
    | some '\\' => adv; strBody (acc.push '\\')
    | some '\'' => adv; strBody (acc.push '\'')
    | some 'x' => adv; strBody (acc.push (Char.ofNat (← hexDigits 0 2)))
    | some 'u' =>
      adv
      if (← peek) == some '{' then adv; strBody (acc.push (Char.ofNat (← braceHex)))
      else strBody (acc.push (Char.ofNat (← hexDigits 0 4)))
    | _ => throw "string escape"
  | some c => adv; strBody (acc.push c)

mutual
partial def lit : P Lit := do
  ws
  match ← peek with
  | some '"' => adv; return .str (← strBody)
  | some '#' =>
    adv
    if (← peek) != some '[' then throw "#"
    adv
    return .arr (← items ']')
  | some '[' => adv; return .arr (← items ']')
  | some '(' =>
    adv
    let xs ← items ')'
    return if xs.size == 1 then xs[0]! else .tup xs
  | some c =>
    if c.isDigit then return .nat (← number)
    if isIdChar c then
      let n ← ident
      -- A constructor application: atoms up to the next separator.
      let mut args := #[]
      repeat
        ws
        match ← peek with
        | some '"' => adv; args := args.push (.str (← strBody))
        | some d =>
          if d.isDigit then args := args.push (.nat (← number)) else break
        | none => break
      return if args.isEmpty then .name n else .app n args
    throw s!"unexpected {c}"
  | none => throw "unexpected end"

partial def items (close : Char) : P (Array Lit) := do
  ws
  if (← peek) == some close then adv; return #[]
  let mut out := #[]
  repeat
    out := out.push (← lit)
    ws
    match ← peek with
    | some ',' => adv
    | some c => if c == close then adv; break else throw s!"expected , or {close}, got {c}"
    | none => throw "unexpected end"
  return out
end

/-- Position just after `:=` of `def <name>` in `cs`, if any. -/
def findDef (cs : Array Char) (name : String) : Option Nat := Id.run do
  let pat := s!"\ndef {name} ".toList.toArray
  let n := pat.size
  for i in [0:cs.size] do
    if cs[i]! == '\n' && (pat.size + i ≤ cs.size) && (List.range n).all (fun k => cs[i + k]! == pat[k]!) then
      -- the `:=` after the signature
      for j in [i + n:cs.size] do
        if cs[j]! == ':' && cs[j + 1]? == some '=' then return some (j + 2)
      return none
  return none

def table (cs : Array Char) (name : String) : Except String Lit := do
  let some i := findDef cs name | throw s!"Program: no {name}"
  match (lit.run { cs, i }) with
  | .ok (v, _) => return v
  | .error e => throw s!"Program.{name}: {e}"

def Lit.nat! : Lit → Nat | .nat n => n | _ => 0
def Lit.str! : Lit → String | .str s => s | .name s => s | _ => ""
def Lit.bool! : Lit → Bool | .name "true" => true | _ => false
def Lit.arr! : Lit → Array Lit | .arr xs => xs | _ => #[]

def Lit.bound : Lit → Bound
  | .app f #[.nat k, .nat s] => if f.endsWith "cell" then .cell k s else .ext "?" "?"
  | .app _ #[.str n] => .ext n n
  | .app _ #[.str n, .str c] => .ext n c
  | _ => .ext "?" "?"

/-- `| k => M_x.instantiate ⟨pd, mods[v]!, inst * progSize + B⟩`: each module's base `B`. -/
def bases (cs : Array Char) (count : Nat) : Array Nat := Id.run do
  let mut out := Array.replicate count 0
  let some start := findDef cs "instantiateOneD" | return out
  let line := ".instantiate ⟨".toList.toArray
  let mut i := start
  -- up to the next `def`
  let stop := (findDef (cs.extract start cs.size) "instantiateOne").map (· + start) |>.getD cs.size
  while i < stop do
    -- an arm starts with `| `
    if cs[i]! == '|' && cs[i + 1]? == some ' ' then
      let mut j := i + 2
      let mut k := 0
      while j < stop && cs[j]!.isDigit do
        k := k * 10 + (cs[j]!.toNat - '0'.toNat)
        j := j + 1
      if j > i + 2 then
        -- find `.instantiate ⟨` on this line, then the last number before `⟩`
        let mut e := j
        while e < stop && cs[e]! != '\n' do e := e + 1
        let seg := cs.extract j e
        let hasInst := (List.range seg.size).any fun p =>
          p + line.size ≤ seg.size && (List.range line.size).all fun q => seg[p + q]! == line[q]!
        if hasInst then
          let mut b := 0
          let mut cur : Option Nat := none
          for c in seg do
            if c.isDigit then cur := some ((cur.getD 0) * 10 + (c.toNat - '0'.toNat))
            else if let some x := cur then b := x; cur := none
          if k < count then out := out.set! k b
        i := e
      else i := i + 1
    else i := i + 1
  return out

/-- The program's tables, from the text of `Program.lean`. -/
def program (text : String) : Except String Program := do
  let cs := text.toList.toArray
  let mods := (← table cs "tdzs").arr!.map fun x => (x.str!.splitOn ".").head!
  return {
    progSize := (← table cs "progSize").nat!, moduleCount := (← table cs "moduleCount").nat!,
    shared := (← table cs "shared").arr!.map Lit.bool!, modules := mods,
    bases := bases cs mods.size,
    namespaces := (← table cs "namespaces").arr!.map fun ns => ns.arr!.map fun x => match x with
      | .tup #[n, b] => (n.str!, b.bound)
      | _ => ("?", .ext "?" "?"),
    bindings := (← table cs "bindings").arr!.map fun bs => bs.arr!.map Lit.bound,
    requests := (← table cs "requests").arr!.map fun rs => rs.arr!.map Lit.nat!,
    paths := (← table cs "paths").arr!.map Lit.str!,
    exportTable := (← table cs "exportTable").arr!.map fun es => es.arr!.map fun x => match x with
      | .tup #[n, k, s] => (n.str!, k.nat!, s.nat!)
      | _ => ("?", 0, 0) }

end JsLean.Deep.ProgramText

namespace JsLean.Deep

/-- Load a linked program: its tables from `Program.lean`, its modules' IR from `dir`
(`<module>.ir`). -/
def loadProgram (programLean : System.FilePath) (dir : System.FilePath) : IO Loaded := do
  let prog ← match ProgramText.program (← IO.FS.readFile programLean) with
    | .ok p => pure p
    | .error e => throw (IO.userError e)
  let mods ← prog.modules.mapM fun m => do
    let f := dir / s!"{m}.ir"
    match Reader.run Reader.module (← IO.FS.readBinFile f) with
    | .ok x => pure x
    | .error e => throw (IO.userError s!"{f}: {e}")
  return Loaded.ofIR prog mods

end JsLean.Deep
