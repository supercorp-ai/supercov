import Lean
import JsLean.Deep.IR
/-!
Convert generated Lean (a module, or the linked `Program.lean`) to the deep IR.

    lake env lean --run TestRuns/DeepConvert.lean <out dir> <file.lean>…

Each `M_x.lean` becomes `<out dir>/M_x.ir`. The generated text is parsed with Lean's own parser,
so the IR has the structure Lean elaborates. (The linked program's tables are read from
`Program.lean` when a run loads it: `JsLean.Deep.loadProgram`.)
-/
open Lean Parser JsLean JsLean.Deep

namespace DeepConvert

structure St where
  /-- Names in scope, innermost first: name ↦ slot. -/
  scope : List (String × Nat) := []
  next : Nat := 0
  /-- The module's definitions with parameters, by name ↦ index. -/
  defs : Std.HashMap String Nat := {}
  consts : Std.HashMap String DV := {}
  warnings : Array String := #[]

abbrev CM := StateT St (Except String)

def kindStr (s : Syntax) : String := s.getKind.toString

def fail {α} (what : String) (s : Syntax) : CM α :=
  throw s!"{what}: {kindStr s} `{(s.reprint.getD "").trimAscii.toString.take 200}`"

def fresh (name : String) : CM Nat := do
  let st ← get
  set { st with scope := (name, st.next) :: st.scope, next := st.next + 1 }
  return st.next

def lookup (name : String) : CM (Option Nat) := do
  return ((← get).scope.lookup name)

/-- Run `m` in a nested scope: names it binds are not visible after it. -/
def inScope {α} (m : CM α) : CM α := do
  let saved := (← get).scope
  let r ← m
  modify fun st => { st with scope := saved }
  return r

def identName (s : Syntax) : String := s.getId.toString (escape := false)

def strip (s : Syntax) : Syntax :=
  match s.getKind with
  | ``Term.paren => s[1]
  | ``Term.typeAscription => s[1]
  | _ => s

partial def unparen (s : Syntax) : Syntax :=
  let t := strip s
  if t == s then s else unparen t

/-- Constant folding of library calls on literals (`Val.str (Str.ofString "x")`). -/
def fold (o : Op) (args : Array Deep.Expr) : Deep.Expr :=
  match o, args with
  | .strOfString, #[.lit (.str s)] => .lit (.jstr (Str.ofString s))
  | .valStr, #[.lit (.jstr s)] => .lit (.val (.str s))
  | .valNum, #[.lit (.num f)] => .lit (.val (.num f))
  | .valNum, #[.lit (.nat n)] => .lit (.val (.num (Float.ofNat n)))
  | .valBool, #[.lit (.bool b)] => .lit (.val (.bool b))
  | .valExt, #[.lit (.str s)] => .lit (.val (.ext s))
  | .neg, #[.lit (.num f)] => .lit (.num (-f))
  | .neg, #[.lit (.nat n)] => .lit (.num (-(Float.ofNat n)))
  | .pureUnit, _ => .lit .unit
  | o, args => .op o args

def ctorLit : String → Option DV
  | "Val.undef" | "undef" => some (.val .undef)
  | "Val.null" | "null" => some (.val .null)
  | "true" | "Bool.true" => some (.bool true)
  | "false" | "Bool.false" => some (.bool false)
  | "fuel" | "Abrupt.fuel" => some (.abrupt .fuel)
  | "none" | "Option.none" => some (.opt none)
  | _ => none

mutual
partial def term (s : Syntax) : CM Deep.Expr := do
  let s := unparen s
  match s.getKind with
  | `ident => identTerm s
  | `num => return .lit (.nat (s.isNatLit?.getD 0))
  | `str => return .lit (.str (s.isStrLit?.getD ""))
  | `scientific =>
    match s.isScientificLit? with
    | some (m, sign, e) => return .lit (.num (Float.ofScientific m sign e))
    | none => fail "scientific" s
  | ``Term.app => app s
  | ``Term.nestedAction => doElemTerm s[1]
  | ``Term.do => return .block (← inScope (doSeq s[1]))
  | ``Term.dotIdent =>
    match ctorLit (identName s[1]) with
    | some v => return .lit v
    | none => fail "constructor" s
  | ``Term.tuple =>
    let elems := s[1].getArgs
    if elems.isEmpty then return .lit .unit
    -- `(a, b, c)`: a, ",", [b, ",", c]
    let first ← term elems[0]!
    let rest := (elems[2]?.map (·.getArgs.filter (fun x => !x.isAtom))).getD #[]
    let restE ← rest.mapM term
    return tupleOf (#[first] ++ restE)
  | `«term#[_,]» => return .arr (← s[1].getArgs.filter (fun x => !x.isAtom) |>.mapM term)
  | `«term[_]» => return .arr (← s[1].getArgs.filter (fun x => !x.isAtom) |>.mapM term)
  | `«term_++_» => return .op .append #[← term s[0], ← term s[2]]
  | `«term_+_» => return .op .nadd #[← term s[0], ← term s[2]]
  | `«term_-_» => return .op .nsub #[← term s[0], ← term s[2]]
  | `«term_*_» => return .op .nmul #[← term s[0], ← term s[2]]
  | `«term_/_» =>
    match ← term s[0], ← term s[2] with
    | .lit (.num a), .lit (.num b) => return .lit (.num (a / b))
    | a, b => return .op .ndiv #[a, b]
  | `«term_&&_» => return .and (← term s[0]) (← term s[2])
  | `«term_||_» => return .or (← term s[0]) (← term s[2])
  | `«term_==_» => return .op .beq #[← term s[0], ← term s[2]]
  | `«term_!=_» => return .op .bne #[← term s[0], ← term s[2]]
  | `«term!_» => return .op .not #[← term s[1]]
  | `«term-_» => return fold .neg #[← term s[1]]
  | `«term__[_]_!» => return .op .idxBang #[← term s[0], ← term s[3]]
  | `«term__[_]_?» => return .op .idxOpt #[← term s[0], ← term s[3]]
  | `Lean.«term_Matches_|» =>
    let pats := s[2].getArgs.filter (fun x => !x.isAtom)
    let e ← term s[0]
    match pats with
    | #[p] => return .matches e (← inScope (pat p))
    | _ =>
      -- `e matches p | q`: the patterns bind nothing.
      let ms ← pats.mapM fun p => do return Deep.Expr.matches e (← inScope (pat p))
      return ms.pop.foldr (fun m acc => .or m acc) ms.back!
  | ``Term.proj =>
    -- `x.getD`, `x.size` without arguments.
    let f := identName s[2]
    let x ← term s[0]
    match f with
    | "size" => return .op .size #[x]
    | _ => fail "projection" s
  | ``termIfThenElse =>
    return .ite (← term s[1]) (← term s[3]) (← term s[5])
  | ``Term.let =>
    -- `let x := v; b` (term level); `let _ := x; b` is a no-op.
    let decl := s[2][0]
    if decl.getKind != ``Term.letIdDecl then fail "let" s
    let id := decl[0][0]
    let v ← term decl[4]
    if id.getKind == ``Term.hole then term s[4]
    else
      inScope do
        let slot ← fresh (identName id)
        return .letE slot v (← term s[4])
  | ``Term.match => matchTerm s
  | `Std.Legacy.Range.«term[_:_]» | `Std.Range.«term[_:_]» =>
    return .range (← term s[1]) (← term s[3])
  | _ => fail "term" s

partial def tupleOf (xs : Array Deep.Expr) : Deep.Expr :=
  if xs.size ≤ 1 then xs[0]!
  else .tup xs[0]! (tupleOf (xs.extract 1 xs.size))

partial def identTerm (s : Syntax) : CM Deep.Expr := do
  let n := identName s
  if let some slot ← lookup n then return .var slot
  if let some v := ctorLit n then return .lit v
  if let some v := (← get).consts[n]? then return .lit v
  -- `lk.d`, `args.size`: a field of a local.
  match n.splitOn "." with
  | [x, f] =>
    if let some slot ← lookup x then
      match f with
      | "d" => return .op .linkD #[.var slot]
      | "mod" => return .op .linkMod #[.var slot]
      | "base" => return .op .linkBase #[.var slot]
      | "size" => return .op .size #[.var slot]
      | _ => fail "field" s
  | _ => pure ()
  match Op.ofName n with
  | some o => return fold o #[]
  | none =>
    if let some i := (← get).defs[n]? then return .call i #[]
    -- A name the generated Lean does not bind (it would not elaborate): fails when run.
    modify fun st => { st with warnings := st.warnings.push s!"unbound identifier {n}" }
    return .op .unsup #[.lit (.str s!"unbound identifier {n} in the generated Lean")]

/-- A function application. -/
partial def app (s : Syntax) : CM Deep.Expr := do
  let f := unparen s[0]
  let args := s[1].getArgs
  if f.getKind == ``Term.proj then
    -- `(x).getD v`, `args.extract 0 args.size`
    let x ← term f[0]
    match identName f[2] with
    | "getD" => return .op .getD (#[x] ++ (← args.mapM term))
    | "extract" => return .op .extract (#[x] ++ (← args.mapM term))
    | "push" => return .op .push (#[x] ++ (← args.mapM term))
    | m => fail s!"method {m}" s
  if f.getKind == ``Term.dotIdent then
    let c := identName f[1]
    match c, args with
    | "throw", #[a] => return .op .mkThrow #[← term a]
    | _, _ => fail s!"constructor application .{c}" s
  if !f.isIdent then fail "application head" s
  let n := identName f
  -- `x.extract a b` where `x` is a local
  match n.splitOn "." with
  | [x, m] =>
    if let some slot ← lookup x then
      match m with
      | "extract" => return .op .extract (#[.var slot] ++ (← args.mapM term))
      | "push" => return .op .push (#[.var slot] ++ (← args.mapM term))
      | _ => fail "method of a local" s
  | _ => pure ()
  match n, args with
  | "pure", #[a] => term a
  | "liftJS", #[a] => return .liftJS (← term a)
  | "asyncRun", #[a] => return .async (← term a)
  | _, _ =>
    match Op.ofName n with
    | some o => return fold o (← args.mapM term)
    | none =>
      if let some i := (← get).defs[n]? then return .call i (← args.mapM term)
      fail s!"function {n}" s

/-- A do element used as a term (`(← e)`, `(← if …)`). -/
partial def doElemTerm (s : Syntax) : CM Deep.Expr := do
  if s.getKind == ``Term.doExpr then term s[0]
  else return .block (← inScope (doElem s))

partial def doSeq (s : Syntax) : CM (Array Stmt) := do
  -- doSeqIndent / doSeqBracketed: items in a null node.
  let items := match s.getKind with
    | ``Term.doSeqIndent => s[0].getArgs
    | ``Term.doSeqBracketed => s[1].getArgs
    | _ => #[]
  let mut out := #[]
  for it in items do
    out := out ++ (← doElem it[0])
  return out

partial def letIdBind (decl : Syntax) (arrow : Bool) : CM (Array Stmt) := do
  -- letIdDecl: letId, binders, type, ":=", value  /  doIdDecl: ident, type, "←", doElem
  if arrow then
    let v ← doElemTerm decl[3]
    let id := decl[0]
    if id.getKind == ``Term.hole then return #[.expr v]
    let slot ← fresh (identName id)
    return #[.bind slot v]
  let id := decl[0][0]
  if id.getKind == ``Term.hole then
    -- `let _ := x`: pure, nothing to run.
    return #[]
  let v ← term decl[4]
  let slot ← fresh (identName id)
  return #[.bind slot v]

partial def reassign (name : Syntax) (v : Deep.Expr) : CM (Array Stmt) := do
  match ← lookup (identName name) with
  | some slot => return #[.bind slot v]
  | none => fail "reassignment of an unknown variable" name

partial def doElem (s : Syntax) : CM (Array Stmt) := do
  match s.getKind with
  | ``Term.doExpr => return #[.expr (← term s[0])]
  | ``Term.doLet =>
    let decl := s[3][0]
    if decl.getKind != ``Term.letIdDecl then fail "let pattern" s
    letIdBind decl false
  | ``Term.doLetArrow =>
    let decl := s[3]
    if decl.getKind != ``Term.doIdDecl then fail "let ← pattern" s
    letIdBind decl true
  | ``Term.doReassign =>
    let decl := s[0]
    reassign decl[0][0] (← term decl[4])
  | ``Term.doReassignArrow =>
    let decl := s[0]
    reassign decl[0] (← doElemTerm decl[3])
  | ``Term.doReturn =>
    if s[1].getNumArgs == 0 then return #[.ret (.lit .unit)]
    return #[.ret (← term s[1][0])]
  | ``Term.doBreak => return #[.brk]
  | ``Term.doContinue => return #[.cont]
  | ``Term.doNested => doSeq s[1]
  | ``Term.doIf =>
    let cond := s[1]
    if cond.getKind != ``Term.doIfProp || cond[0].getNumArgs != 0 then fail "if" s
    if s[4].getNumArgs != 0 then fail "else if" s
    let c ← term cond[1]
    let t ← inScope (doSeq s[3])
    let e ← if s[5].getNumArgs == 0 then pure #[] else inScope (doSeq s[5][1])
    return #[.ite c t e]
  | ``Term.doFor =>
    let decls := s[1].getArgs
    if decls.size != 1 then fail "for over several collections" s
    let decl := decls[0]!
    if decl[0].getNumArgs != 0 then fail "for with a membership proof" s
    let coll ← term decl[3]
    inScope do
      let x := decl[1]
      let slot ← if x.getKind == ``Term.hole then pure none else some <$> fresh (identName x)
      return #[.forIn slot coll (← doSeq s[5])]
  | ``Term.doTry =>
    let body ← inScope (doSeq s[1])
    let catches := s[2].getArgs
    let c ← match catches with
      | #[] => pure none
      | #[k] =>
        if k.getKind != ``Term.doCatch then fail "catch" k
        inScope do
          let slot ← fresh (identName k[1])
          return some (slot, ← doSeq k[4])
      | _ => fail "several catch blocks" s
    let fin ← if s[3].getNumArgs == 0 then pure none else some <$> inScope (doSeq s[3][0][1])
    return #[.tryC body c fin]
  | ``Term.doMatch =>
    let discrs := s[4].getArgs.filter (fun x => !x.isAtom)
    if discrs.size != 1 then fail "match on several values" s
    let e ← term discrs[0]![1]
    let alts ← s[6][0].getArgs.mapM fun alt => inScope do
      let ps := alt[1].getArgs.filter (fun x => !x.isAtom)
      if ps.size != 1 then fail "alternative patterns" alt
      let qs := ps[0]!.getArgs.filter (fun x => !x.isAtom)
      if qs.size != 1 then fail "match pattern" alt
      let p ← pat qs[0]!
      return (p, ← doSeq alt[3])
    return #[.mtch e alts]
  | _ => fail "do element" s

partial def matchTerm (s : Syntax) : CM Deep.Expr := do
  let discrs := s[3].getArgs.filter (fun x => !x.isAtom)
  if discrs.size != 1 then fail "match on several values" s
  let e ← term discrs[0]![1]
  let alts ← s[5][0].getArgs.mapM fun alt => inScope do
    let ps := alt[1].getArgs.filter (fun x => !x.isAtom)
    let qs := ps[0]!.getArgs.filter (fun x => !x.isAtom)
    if qs.size != 1 then fail "match pattern" alt
    let p ← pat qs[0]!
    return (p, ← term alt[3])
  return .mtch e alts

partial def pat (s : Syntax) : CM Pat := do
  let s := unparen s
  match s.getKind with
  | ``Term.hole => return .wild
  | `num => return .nat (s.isNatLit?.getD 0)
  | `str => return .str (s.isStrLit?.getD "")
  | ``Term.dotIdent => return .ctor (identName s[1]) #[]
  | `ident =>
    let n := identName s
    if (ctorLit n).isSome then return .ctor (n.splitOn ".").getLast! #[]
    return .var (← fresh n)
  | ``Term.app =>
    let f := unparen s[0]
    let c ← if f.getKind == ``Term.dotIdent then pure (identName f[1])
      else if f.isIdent then pure ((identName f).splitOn ".").getLast!
      else fail "pattern head" s
    return .ctor c (← s[1].getArgs.mapM pat)
  | _ => fail "pattern" s
end


/-! ## Data tables -/

/-- A literal table entry: numbers, strings, Booleans, arrays and lists, tuples, constructor
applications (`Bound.cell 0 1`, `.inr 3`) as `[name, args…]`, other names as strings. -/
partial def lit (s : Syntax) : Except String DV := do
  let s := unparen s
  match s.getKind with
  | `num => return .nat (s.isNatLit?.getD 0)
  | `str => return .str (s.isStrLit?.getD "")
  | `ident =>
    match identName s with
    | "true" => return .bool true
    | "false" => return .bool false
    | n => return .str n
  | `«term#[_,]» | `«term[_]» => return .arr (← (s[1].getArgs.filter (!·.isAtom)).mapM lit)
  | ``Term.tuple =>
    let elems := s[1].getArgs
    if elems.isEmpty then return .unit
    let rest := (elems[2]?.map (·.getArgs.filter (!·.isAtom))).getD #[]
    let xs ← (#[elems[0]!] ++ rest).mapM lit
    return xs.pop.foldr (fun x acc => .tup x acc) xs.back!
  | ``Term.dotIdent => return .arr #[.str (identName s[1])]
  | ``Term.app =>
    let f := unparen s[0]
    let c := if f.getKind == ``Term.dotIdent then identName f[1] else identName f
    return .arr (#[.str ((c.splitOn ".").getLast!)] ++ (← s[1].getArgs.mapM lit))
  | k => throw s!"table literal {k}: {(s.reprint.getD "").take 100}"

def _root_.JsLean.Deep.DV.nat! : DV → Nat | .nat n => n | _ => 0
def _root_.JsLean.Deep.DV.str! : DV → String | .str s => s | _ => ""
def _root_.JsLean.Deep.DV.bool! : DV → Bool | .bool b => b | _ => false
def _root_.JsLean.Deep.DV.arr! : DV → Array DV | .arr xs => xs | _ => #[]

/-- A parsed `def`: name, binders, body. -/
structure DefSyn where
  name : String
  params : Array String
  body : Syntax

def defsOf (cmds : Array Syntax) : Array DefSyn := Id.run do
  let mut out := #[]
  for c in cmds do
    if c.getKind != ``Command.declaration then continue
    let d := c[1]
    if d.getKind != ``Command.definition then continue
    let name := identName d[1][0]
    let binders := d[2][0].getArgs
    let params := binders.foldl (fun acc b =>
      if b.getKind == ``Term.explicitBinder then acc ++ (b[1].getArgs.map identName) else acc) #[]
    if d[3].getKind != ``Command.declValSimple then continue
    out := out.push { name, params, body := d[3][1] }
  return out

/-- Commands of a file, parsed. -/
def parseFile (env : Environment) (path : String) : IO (Array Syntax) := do
  let input ← IO.FS.readFile path
  let inputCtx := Parser.mkInputContext input path
  let pmctx : ParserModuleContext := { env, options := {} }
  let (_, st0, msgs0) ← Parser.parseHeader inputCtx
  let mut st := st0
  let mut msgs := msgs0
  let mut out := #[]
  repeat
    let (cmd, st', msgs') := Parser.parseCommand inputCtx pmctx st msgs
    st := st'
    msgs := msgs'
    if Parser.isTerminalCommand cmd then break
    out := out.push cmd
  if msgs.hasErrors then
    throw (IO.userError s!"{path}: parse errors: {← (msgs.toList.map (·.data.toString)).mapM id}")
  return out

def skipped : List String :=
  ["dispatchL", "localDispatch", "dispatch", "init", "functionValue", "arities", "tdz",
   "importNames", "importCanon", "functions", "exports", "loopBound", "names"]

def convertModule (name : String) (cmds : Array Syntax) : Except String Deep.Module := do
  let ds := defsOf cmds
  let table (n : String) : Except String DV := do
    match ds.find? (·.name == n) with
    | some d => lit d.body
    | none => return .arr #[]
  let consts : Std.HashMap String DV :=
    match ds.find? (·.name == "loopBound") with
    | some d => match lit d.body with | .ok v => ({} : Std.HashMap String DV).insert "loopBound" v | _ => {}
    | none => {}
  let code := ds.filter (fun d => !skipped.contains d.name)
  let defIdx : Std.HashMap String Nat := code.foldl (fun (m : Std.HashMap String Nat) d =>
    m.insert d.name m.size) {}
  let mut defs := #[]
  for d in code do
    let st : St := { defs := defIdx, consts }
    let conv : CM Deep.Expr := do
      for p in d.params do discard (fresh p)
      term d.body
    match conv.run st with
    | .ok (body, st') => defs := defs.push { name := d.name, params := d.params.size, slots := st'.next, body }
    | .error e => throw s!"{name}.{d.name}: {e}"
  let arities := (← table "arities").arr!.map DV.nat!
  -- Function ids run to the last `fN` (modules translated before `arities` have no table).
  let fnIds := code.filterMap fun d => if d.name.startsWith "f" then (d.name.drop 1).toString.toNat? else none
  let mut fns := Array.replicate (max arities.size (fnIds.foldl (fun m n => max m (n + 1)) 0)) 0
  for (d, i) in code.zipIdx do
    if d.name.startsWith "f" then
      if let some n := (d.name.drop 1).toString.toNat? then
        if n < fns.size then fns := fns.set! n (i + 1)
  -- `functionValue mod fid`: match fid with | k => e
  let mut fv := #[]
  if let some d := ds.find? (·.name == "functionValue") then
    let m := unparen d.body
    if m.getKind == ``Term.match then
      for alt in m[5][0].getArgs do
        let ps := alt[1].getArgs.filter (!·.isAtom)
        let qs := ps[0]!.getArgs.filter (!·.isAtom)
        let q := unparen qs[0]!
        if q.getKind == `num then
          let st : St := { defs := defIdx, consts }
          let conv : CM Deep.Expr := do
            discard (fresh "mod")
            term alt[3]
          match conv.run st with
          | .ok (e, _) => fv := fv.push (q.isNatLit?.getD 0, e)
          | .error e => throw s!"{name}.functionValue: {e}"
  let exports := (← table "exports").arr!.map fun x => match x with
    | .tup (.str n) (.arr #[.str c, .nat k]) => (n, c == "inr", k)
    | _ => ("?", false, 0)
  let functions := (← table "functions").arr!.map fun x => match x with
    | .tup (.str n) (.tup (.nat l) (.nat f)) => (n, l, f)
    | _ => ("?", 0, 0)
  return {
    name, defs, fns, arities,
    tdz := (← table "tdz").arr!.map DV.bool!,
    importNames := (← table "importNames").arr!.map DV.str!,
    importCanon := (← table "importCanon").arr!.map DV.str!,
    instantiate := defIdx["instantiate"]?, body := defIdx["body"]?,
    functionValue := fv, exports, functions,
    names := (← table "names").arr!.map DV.str! }

/-! ## The IR as Lean text (for proofs: the kernel reads a term, not a file) -/

def q (s : String) : String := (Json.str s).compress

def floatText (f : Float) : String :=
  let n := f.abs.toUInt64.toNat
  if f.abs == Float.ofNat n && n < 1000000000 then
    if f < 0 then s!"(-(Float.ofNat {n}))" else s!"(Float.ofNat {n})"
  else s!"(Float.ofBits {f.toBits.toNat})"

def valText : Val → String
  | .undef => "Val.undef"
  | .null => "Val.null"
  | .bool b => s!"(Val.bool {b})"
  | .num f => s!"(Val.num {floatText f})"
  | .str s => s!"(Val.str (Str.ofString {q s.toString}))"
  | .ref r => s!"(Val.ref {r})"
  | .ext n => s!"(Val.ext {q n})"

def arrText {α} (xs : Array α) (f : α → String) : String :=
  "#[" ++ ", ".intercalate (xs.toList.map f) ++ "]"

partial def dvText : DV → String
  | .unit => "DV.unit"
  | .val v => s!"(DV.val {valText v})"
  | .bool b => s!"(DV.bool {b})"
  | .num f => s!"(DV.num {floatText f})"
  | .nat n => s!"(DV.nat {n})"
  | .str s => s!"(DV.str {q s})"
  | .jstr s => s!"(DV.jstr (Str.ofString {q s.toString}))"
  | .abrupt .fuel => "(DV.abrupt Abrupt.fuel)"
  | .abrupt (.unsup w) => s!"(DV.abrupt (Abrupt.unsup {q w}))"
  | .vals xs => s!"(DV.vals {arrText xs valText})"
  | .arr xs => s!"(DV.arr {arrText xs dvText})"
  | .tup a b => s!"(DV.tup {dvText a} {dvText b})"
  | .opt none => "(DV.opt none)"
  | .opt (some x) => s!"(DV.opt (some {dvText x}))"
  | .range a b => s!"(DV.range {a} {b})"
  | _ => "DV.unit"

partial def patText : Pat → String
  | .wild => "Pat.wild"
  | .var s => s!"(Pat.var {s})"
  | .ctor n args => s!"(Pat.ctor {q n} {arrText args patText})"
  | .nat n => s!"(Pat.nat {n})"
  | .str s => s!"(Pat.str {q s})"

def opText (o : Op) : String :=
  let r := toString (repr o)
  "Op." ++ (r.splitOn ".").getLast!

def optText (o : Option Nat) : String := match o with | none => "none" | some n => s!"(some {n})"

mutual
partial def exprText : Deep.Expr → String
  | .lit v => s!"(Expr.lit {dvText v})"
  | .var s => s!"(Expr.var {s})"
  | .op o args => s!"(Expr.op {opText o} {arrText args exprText})"
  | .call i args => s!"(Expr.call {i} {arrText args exprText})"
  | .arr xs => s!"(Expr.arr {arrText xs exprText})"
  | .tup a b => s!"(Expr.tup {exprText a} {exprText b})"
  | .block b => s!"(Expr.block {arrText b stmtText})"
  | .ite c t e => s!"(Expr.ite {exprText c} {exprText t} {exprText e})"
  | .and a b => s!"(Expr.and {exprText a} {exprText b})"
  | .or a b => s!"(Expr.or {exprText a} {exprText b})"
  | .matches e p => s!"(Expr.matches {exprText e} {patText p})"
  | .mtch e alts => s!"(Expr.mtch {exprText e} {arrText alts fun (p, x) => s!"({patText p}, {exprText x})"})"
  | .liftJS e => s!"(Expr.liftJS {exprText e})"
  | .range a b => s!"(Expr.range {exprText a} {exprText b})"
  | .letE s v b => s!"(Expr.letE {s} {exprText v} {exprText b})"
  | .async b => s!"(Expr.async {exprText b})"

partial def stmtText : Stmt → String
  | .expr e => s!"(Stmt.expr {exprText e})"
  | .bind s e => s!"(Stmt.bind {optText s} {exprText e})"
  | .ite c t e => s!"(Stmt.ite {exprText c} {arrText t stmtText} {arrText e stmtText})"
  | .forIn s c b => s!"(Stmt.forIn {optText s} {exprText c} {arrText b stmtText})"
  | .ret e => s!"(Stmt.ret {exprText e})"
  | .brk => "Stmt.brk"
  | .cont => "Stmt.cont"
  | .tryC b c f =>
    let ct := match c with
      | none => "none"
      | some (s, h) => s!"(some ({s}, {arrText h stmtText}))"
    let ft := match f with
      | none => "none"
      | some f => s!"(some {arrText f stmtText})"
    s!"(Stmt.tryC {arrText b stmtText} {ct} {ft})"
  | .mtch e alts => s!"(Stmt.mtch {exprText e} {arrText alts fun (p, x) => s!"({patText p}, {arrText x stmtText})"})"
end

def moduleText (defName : String) (m : Deep.Module) : String :=
  let defs := arrText m.defs fun d =>
    s!"\{ name := {q d.name}, params := {d.params}, slots := {d.slots}, body := {exprText d.body} }"
  s!"def {defName} : Deep.Module := \{
  name := {q m.name}
  defs := {defs}
  fns := {arrText m.fns toString}
  arities := {arrText m.arities toString}
  tdz := {arrText m.tdz toString}
  importNames := {arrText m.importNames q}
  importCanon := {arrText m.importCanon q}
  instantiate := {optText m.instantiate}
  body := {optText m.body}
  functionValue := {arrText m.functionValue fun (n, e) => s!"({n}, {exprText e})"}
  exports := {arrText m.exports fun (n, b, k) => s!"({q n}, {b}, {k})"}
  functions := {arrText m.functions fun (n, l, f) => s!"({q n}, {l}, {f})"}
  names := {arrText m.names q} }"

end DeepConvert

open DeepConvert in
unsafe def main (args : List String) : IO UInt32 := do
  let outDir :: files := args | IO.eprintln "usage: DeepConvert <out dir> <file.lean>… | --lean <def name> <file.lean>"; return 2
  if outDir == "--lean" then
    -- The IR of one module as a Lean definition, on stdout.
    let [defName, f] := files | IO.eprintln "usage: DeepConvert --lean <def name> <file.lean>"; return 2
    initSearchPath (← findSysroot)
    enableInitializersExecution
    let env ← importModules #[{ module := `Lean }] {} 0 (loadExts := true)
    let cmds ← parseFile env f
    match convertModule ((System.FilePath.mk f).fileStem.getD f) cmds with
    | .ok m => IO.println (moduleText defName m); return 0
    | .error e => IO.eprintln e; return 1
  initSearchPath (← findSysroot)
  enableInitializersExecution
  let t0 ← IO.monoMsNow
  let env ← importModules #[{ module := `Lean }] {} 0 (loadExts := true)
  let t1 ← IO.monoMsNow
  IO.FS.createDirAll outDir
  let mut failed := 0
  for f in files do
    let base := ((System.FilePath.mk f).fileStem.getD f)
    let cmds ← parseFile env f
    let r : Except String ByteArray := (convertModule base cmds).map fun m => ({} : Writer).module m |>.out
    match r with
    | .ok bytes => IO.FS.writeBinFile (System.FilePath.mk outDir / s!"{base}.ir") bytes
    | .error e => IO.eprintln s!"{f}: {e}"; failed := failed + 1
  IO.eprintln s!"deep convert: {files.length} files, {failed} failed; Lean env {t1 - t0} ms, convert {(← IO.monoMsNow) - t1} ms"
  return if failed == 0 then 0 else 1
