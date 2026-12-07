import JsLean.Builtins
import JsLean.Regex.Match
/-!
# Regular expressions (ECMAScript, non-unicode and `u` mode)

Contract used by the translator and `JsLean.Methods`: `regexNew`, `regexMethod`, `strRegexMethod`.
Patterns follow ECMAScript 2025 (Annex B syntax without `u`); the `v` flag and Unicode property
escapes are `unsup`. Where V8 departs from the specification, this follows V8 (Node is what the
recorded executions ran on); each such place says so.

`matchAll` returns an array of the match results rather than an iterator.
-/
namespace JsLean
open Regex

structure RxFlags where
  d : Bool := false
  g : Bool := false
  i : Bool := false
  m : Bool := false
  s : Bool := false
  u : Bool := false
  v : Bool := false
  y : Bool := false

def RxFlags.parse (f : String) : Option RxFlags := Id.run do
  let mut r : RxFlags := {}
  let mut seen : List Char := []
  for c in f.toList do
    if seen.contains c then return none
    seen := c :: seen
    match c with
    | 'd' => r := { r with d := true }
    | 'g' => r := { r with g := true }
    | 'i' => r := { r with i := true }
    | 'm' => r := { r with m := true }
    | 's' => r := { r with s := true }
    | 'u' => r := { r with u := true }
    | 'v' => r := { r with v := true }
    | 'y' => r := { r with y := true }
    | _ => return none
  if r.u && r.v then return none
  return some r

/-- The `flags` getter: `hasIndices global ignoreCase multiline dotAll unicode unicodeSets sticky`. -/
def RxFlags.str (r : RxFlags) : String :=
  (if r.d then "d" else "") ++ (if r.g then "g" else "") ++ (if r.i then "i" else "") ++
  (if r.m then "m" else "") ++ (if r.s then "s" else "") ++ (if r.u then "u" else "") ++
  (if r.v then "v" else "") ++ (if r.y then "y" else "")

def syntaxError {α} (msg : String) : JS α := do
  throwVal (← newError "SyntaxError" (.str (Str.ofString s!"Invalid regular expression: {msg}")))

/-- Parse a pattern with its flags: a `SyntaxError` for invalid ones, `unsup` for unmodelled ones. -/
def regexCompile (source flags : String) : JS (Pattern × RxFlags) := do
  let some fl := RxFlags.parse flags | syntaxError s!"Invalid flags supplied to RegExp constructor '{flags}'"
  if fl.v then unsup "the v flag (unicodeSets)"
  match Regex.parse source fl.u with
  | .ok p => return (p, fl)
  | .error (.syntax m) => syntaxError m
  | .error (.unsup m) => unsup m

/-- A regex literal `/source/flags` or `new RegExp(source, flags)`. -/
def regexNew (source flags : String) : JS Val := do
  discard (regexCompile source flags)
  return .ref (← alloc { kind := .regex source flags, props := #[(Str.ofString "lastIndex", .num 0)] })

/-! ## Matching on a string -/

def isLead (u : UInt16) : Bool := 0xD800 ≤ u.toNat && u.toNat < 0xDC00
def isTrail (u : UInt16) : Bool := 0xDC00 ≤ u.toNat && u.toNat < 0xE000

/-- A pattern ready to run on one string. -/
structure Prepared where
  pat : Pattern
  fl : RxFlags
  s : Str
  /-- Characters: code points in `u` mode, code units otherwise. -/
  inp : Array Nat
  /-- Code-unit index of each character index (one past the end included). -/
  cpToUnit : Array Nat
  /-- Character index of each code-unit index (a unit inside a pair maps to its pair). -/
  unitToCp : Array Nat
  lfl : Regex.LFlags
  matcher : Regex.Matcher

/-- One match: code-unit ranges of the whole match (index 0) and each group. -/
structure MatchRes where
  caps : Array (Option (Nat × Nat))

def MatchRes.start (r : MatchRes) : Nat := (r.caps[0]?.join.map (·.1)).getD 0
def MatchRes.stop (r : MatchRes) : Nat := (r.caps[0]?.join.map (·.2)).getD 0

def regexEnv (inp : Array Nat) (u : Bool) : Regex.Env := { inp, u, depth := 50000 }

def prepare (pat : Pattern) (fl : RxFlags) (s : Str) : Prepared := Id.run do
  let mut inp : Array Nat := #[]
  let mut cpToUnit : Array Nat := #[]
  let mut unitToCp : Array Nat := #[]
  if fl.u then
    let mut i := 0
    for _ in [0:s.size] do
      if i ≥ s.size then break
      let c := s[i]!
      cpToUnit := cpToUnit.push i
      unitToCp := unitToCp.push inp.size
      if isLead c && i + 1 < s.size && isTrail s[i+1]! then
        unitToCp := unitToCp.push inp.size
        inp := inp.push (0x10000 + (c.toNat - 0xD800) * 1024 + (s[i+1]!.toNat - 0xDC00))
        i := i + 2
      else
        inp := inp.push c.toNat
        i := i + 1
    cpToUnit := cpToUnit.push s.size
    unitToCp := unitToCp.push inp.size
  else
    inp := s.map (·.toNat)
  let lfl : Regex.LFlags := { i := fl.i, m := fl.m, s := fl.s }
  return { pat, fl, s, inp, cpToUnit, unitToCp, lfl, matcher := Regex.compile (regexEnv inp fl.u) lfl true pat.node }

/-- `prepare`, refusing what V8 gets wrong: a `(?i:…)`/`(?-i:…)` group. On a one-byte string V8
compiles case-insensitivity from the regex's own flags, and elsewhere its results change once the
regex is tiered up to native code, so neither the specification nor one fixed behaviour is V8's. -/
def prepareJS (pat : Pattern) (fl : RxFlags) (s : Str) : JS Prepared := do
  if pat.iMods then unsup "a (?i:) or (?-i:) modifiers group (V8 does not follow one semantics)"
  return prepare pat fl s

def Prepared.unit (p : Prepared) (k : Nat) : Nat := if p.fl.u then p.cpToUnit[k]! else k
def Prepared.char (p : Prepared) (k : Nat) : Nat := if p.fl.u then p.unitToCp[k]! else k

/-- Whether code-unit index `k` is between the halves of a surrogate pair. -/
def midPair (s : Str) (k : Nat) : Bool := 0 < k && k < s.size && isLead s[k - 1]! && isTrail s[k]!

def stepBudget : Nat := 50000000

/-- AdvanceStringIndex. -/
def advanceIndex (s : Str) (i : Nat) (unicode : Bool) : Nat :=
  if !unicode || i + 1 ≥ s.size then i + 1
  else if isLead s[i]! && isTrail s[i+1]! then i + 2 else i + 1

/-- One match attempt starting at code-unit index `k`.

V8 in `u` mode also starts matches inside a surrogate pair. There nothing can be consumed (a half
of a pair is not a character), but assertions see two non-word, non-line-terminator neighbours, so
`\B` or a negative lookaround can match empty there. This models it by splitting the pair into two
characters no atom matches. -/
def attempt (p : Prepared) (k : Nat) (budget : Nat) : JS (Option MatchRes × Nat) := do
  let run := fun (m : Regex.Matcher) (pos : Nat) =>
    (m { pos, caps := Array.replicate (p.pat.ncaps + 1) none } (fun y => return some y)).run.run budget
  if p.fl.u && midPair p.s k then
    let c := p.unitToCp[k]!
    let inp := (p.inp.extract 0 c ++ #[Regex.splitLead, Regex.splitTrail]) ++ p.inp.extract (c + 1) p.inp.size
    let m := Regex.compile (regexEnv inp true) p.lfl true p.pat.node
    let toUnit := fun (x : Nat) => if x ≤ c then p.cpToUnit[x]! else if x == c + 1 then k else p.cpToUnit[x - 1]!
    match run m (c + 1) with
    | (.error _, _) => unsup "regular expression step budget or repetition depth"
    | (.ok none, b) => return (none, b)
    | (.ok (some st), b) =>
      let caps := (st.caps.set! 0 (some (c + 1, st.pos))).map (·.map fun (a, e) => (toUnit a, toUnit e))
      return (some { caps }, b)
  match run p.matcher (p.char k) with
  | (.error _, _) => unsup "regular expression step budget or repetition depth"
  | (.ok none, b) => return (none, b)
  | (.ok (some st), b) =>
    let caps := (st.caps.set! 0 (some (p.char k, st.pos))).map (·.map fun (a, e) => (p.unit a, p.unit e))
    return (some { caps }, b)

/-- The first match starting at `from_` or later (only at `from_` when sticky), as V8 searches:
by code unit, and in `u` mode first one unit back when `from_` is inside a surrogate pair (the
specification instead starts at the pair and reports `from_` as the index). -/
def search (p : Prepared) (from_ : Nat) (sticky : Bool) : JS (Option MatchRes) := do
  let mut budget := stepBudget
  if p.fl.u && midPair p.s from_ then
    let (r, b) ← attempt p (from_ - 1) budget
    if r.isSome then return r
    budget := b
  for k in [from_ : p.s.size + 1] do
    let (r, b) ← attempt p k budget
    if r.isSome || sticky then return r
    budget := b
  return none

/-- RegExpBuiltinExec on a lastIndex value: the match, and the lastIndex to store (if any). -/
def execCore (p : Prepared) (li : Nat) : JS (Option MatchRes × Option Nat) := do
  let gy := p.fl.g || p.fl.y
  let lastIndex := if gy then li else 0
  if lastIndex > p.s.size then return (none, if gy then some 0 else none)
  match ← search p lastIndex p.fl.y with
  | none => return (none, if gy then some 0 else none)
  | some r => return (some r, if gy then some r.stop else none)

def lastIndexKey : Key := Str.ofString "lastIndex"

def toLength (v : Val) : JS Nat := do
  let f ← toNum v
  if f.isNaN || f ≤ 0 then return 0
  if f ≥ 9007199254740991.0 then return 9007199254740991
  return f.floorK.toUInt64.toNat

/-- The regex object, its compiled pattern and flags. Own properties other than `lastIndex` could
override `exec` or `flags`, which this does not model. -/
def regexOf (a : Ref) : JS (Pattern × RxFlags × String × String) := do
  let o ← load a
  match o.kind with
  | .regex src fl =>
    if o.props.any (·.1 != lastIndexKey) then unsup "a regex object with own properties"
    let (p, f) ← regexCompile src fl
    return (p, f, src, fl)
  | _ => unsup "not a regex"

/-- RegExpBuiltinExec on the object: reads and writes its `lastIndex`. -/
def execOn (a : Ref) (p : Prepared) : JS (Option MatchRes) := do
  let li ← toLength (← getProp (.ref a) lastIndexKey)
  let (r, set?) ← execCore p li
  if let some n := set? then putProp (.ref a) lastIndexKey (.num n.toFloat)
  return r

def capVal (s : Str) : Option (Nat × Nat) → Val
  | some (a, b) => .str (s.extract a b)
  | none => .undef

/-- Named groups: the `groups` object's properties (22.2.7.2 steps 33–34, duplicate names). -/
def groupProps (p : Prepared) (r : MatchRes) (val : Option (Nat × Nat) → JS Val) : JS (Array (Key × Val)) := do
  let mut props : Array (Key × Val) := #[]
  let mut matched : List String := []
  for i in [1:p.pat.ncaps + 1] do
    if let some (some nm) := p.pat.names[i]? then
      if matched.contains nm then continue
      let c := r.caps[i]?.join
      if c.isSome then matched := nm :: matched
      let v ← val c
      let k := Str.ofString nm
      match props.findIdx? (·.1 == k) with
      | some j => props := props.set! j (k, v)
      | none => props := props.push (k, v)
  return props

def hasNames (p : Prepared) : Bool := p.pat.names.any (·.isSome)

def groupsVal (p : Prepared) (r : MatchRes) : JS Val := do
  if !hasNames p then return .undef
  newObject (← groupProps p r (fun c => return capVal p.s c))

/-- The match array: elements, `index`, `input`, `groups`, and `indices` with the `d` flag. -/
def resultArray (p : Prepared) (r : MatchRes) : JS Val := do
  let elems := (List.range (p.pat.ncaps + 1)).toArray.map fun i => capVal p.s (r.caps[i]?.join)
  let arr ← newArray elems
  putProp arr (Str.ofString "index") (.num r.start.toFloat)
  putProp arr (Str.ofString "input") (.str p.s)
  putProp arr (Str.ofString "groups") (← groupsVal p r)
  if p.fl.d then
    let pair := fun (c : Option (Nat × Nat)) => match c with
      | some (a, b) => newArray #[.num a.toFloat, .num b.toFloat]
      | none => return .undef
    let idx ← newArray (← (List.range (p.pat.ncaps + 1)).toArray.mapM fun i => pair (r.caps[i]?.join))
    let g ← if hasNames p then newObject (← groupProps p r pair) else pure .undef
    putProp idx (Str.ofString "groups") g
    putProp arr (Str.ofString "indices") idx
  return arr

/-- `EscapeRegExpPattern` as V8 does it: `/` outside classes and line terminators escaped. -/
def escapeSource (src : String) : String := Id.run do
  if src.isEmpty then return "(?:)"
  let mut out := ""
  let mut inClass := false
  let mut esc := false
  for c in src.toList do
    if esc then
      esc := false
      -- an escaped line terminator keeps its backslash: `\` newline becomes `\n`
      out := match c with
        | '\n' => out.push 'n'
        | '\r' => out.push 'r'
        | '\u2028' => out ++ "u2028"
        | '\u2029' => out ++ "u2029"
        | _ => out.push c
      continue
    match c with
    | '\\' => esc := true; out := out.push c
    | '[' => inClass := true; out := out.push c
    | ']' => inClass := false; out := out.push c
    | '/' => out := if inClass then out.push c else out ++ "\\/"
    | '\n' => out := out ++ "\\n"
    | '\r' => out := out ++ "\\r"
    | ' ' => out := out ++ "\\u2028"
    | ' ' => out := out ++ "\\u2029"
    | _ => out := out.push c
  return out

/-- A method of a regex object: `test`, `exec`, `toString`, and the flag and `source` getters. -/
def regexMethod (_d : Dispatch) (a : Ref) (_o : Obj) (m : String) (args : Array Val) : JS Val := do
  let (pat, fl, src, _) ← regexOf a
  match m with
  | "exec" | "test" =>
    let s ← toStr (arg args 0)
    let p ← prepareJS pat fl s
    let r ← execOn a p
    if m == "test" then return .bool r.isSome
    match r with
    | some r => resultArray p r
    | none => return .null
  | "toString" => return .str (Str.ofString ("/" ++ escapeSource src ++ "/" ++ fl.str))
  | "source" => return .str (Str.ofString (escapeSource src))
  | "flags" => return .str (Str.ofString fl.str)
  | "global" => return .bool fl.g
  | "ignoreCase" => return .bool fl.i
  | "multiline" => return .bool fl.m
  | "dotAll" => return .bool fl.s
  | "unicode" => return .bool fl.u
  | "unicodeSets" => return .bool fl.v
  | "sticky" => return .bool fl.y
  | "hasIndices" => return .bool fl.d
  | _ => unsup s!"RegExp.prototype.{m}"

/-! ## String methods with a regex -/

/-- GetSubstitution (22.1.3.19.1). `named` is `none` when the pattern has no named groups. -/
def getSubstitution (matched str : Str) (position : Nat) (captures : Array Val)
    (named : Option (String → Val)) (tmpl : Str) : JS Str := do
  let mut out : Str := #[]
  let mut i := 0
  let tailPos := min (position + matched.size) str.size
  let dig := fun (k : Nat) => match tmpl[k]? with | some c => 48 ≤ c.toNat && c.toNat ≤ 57 | none => false
  for _ in [0:tmpl.size] do
    if i ≥ tmpl.size then break
    let c := tmpl[i]!
    if c.toNat != 36 || i + 1 ≥ tmpl.size then out := out.push c; i := i + 1; continue
    let n := tmpl[i+1]!.toNat
    if n == 36 then out := out.push 36; i := i + 2
    else if n == 38 then out := out ++ matched; i := i + 2
    else if n == 96 then out := out ++ str.extract 0 position; i := i + 2
    else if n == 39 then out := out ++ str.extract tailPos str.size; i := i + 2
    else if dig (i + 1) then
      let mut digitCount := if dig (i + 2) then 2 else 1
      let d1 := tmpl[i+1]!.toNat - 48
      let mut index := if digitCount == 2 then d1 * 10 + (tmpl[i+2]!.toNat - 48) else d1
      if index > captures.size && digitCount == 2 then digitCount := 1; index := d1
      if 1 ≤ index && index ≤ captures.size then
        match captures[index - 1]! with
        | .undef => pure ()
        | v => out := out ++ (← toStr v)
      else out := out ++ tmpl.extract i (i + 1 + digitCount)
      i := i + 1 + digitCount
    else if n == 60 then
      match named with
      | none => out := out ++ #[36, 60]; i := i + 2
      | some get =>
        match (List.range (tmpl.size - (i + 2))).find? (fun k => tmpl[i + 2 + k]!.toNat == 62) with
        | none => out := out ++ #[36, 60]; i := i + 2
        | some k =>
          let name := Str.toString (tmpl.extract (i + 2) (i + 2 + k))
          match get name with
          | .undef => pure ()
          | v => out := out ++ (← toStr v)
          i := i + 3 + k
    else out := out.push c; i := i + 1
  return out

/-- Whether a replacement value is a function (closures, built-ins, classes). A value from
untranslated code may or may not be one, so it stays outside the model. -/
def isReplacer : Val → JS Bool
  | .ext _ => unsup "a replacement value from untranslated code"
  | v => isCallable v

/-- RegExp.prototype[@@replace]. -/
def regexReplace (d : Dispatch) (a : Ref) (pat : Pattern) (fl : RxFlags) (s : Str) (rv : Val) : JS Val := do
  let functional ← isReplacer rv
  let tmpl ← if functional then pure #[] else toStr rv
  let p ← prepareJS pat fl s
  if fl.g then putProp (.ref a) lastIndexKey (.num 0)
  let mut results : Array MatchRes := #[]
  for _ in [0:s.size + 2] do
    match ← execOn a p with
    | none => break
    | some r =>
      results := results.push r
      if !fl.g then break
      if r.stop == r.start then
        let thisIndex ← toLength (← getProp (.ref a) lastIndexKey)
        putProp (.ref a) lastIndexKey (.num (advanceIndex s thisIndex fl.u).toFloat)
  let mut acc : Str := #[]
  let mut next := 0
  for r in results do
    let matched := s.extract r.start r.stop
    let position := min r.start s.size
    let captures := (List.range p.pat.ncaps).toArray.map fun i => capVal s (r.caps[i + 1]?.join)
    let replacement ← if functional then do
        let mut args := #[Val.str matched] ++ captures ++ #[.num position.toFloat, .str s]
        if hasNames p then args := args.push (← groupsVal p r)
        toStr (← callVal d rv .undef args)
      else do
        let named : Option (String → Val) := if hasNames p then
          -- Get(groups, name): the participating group of that name, or undefined
          some fun nm =>
            let idxs := (List.range p.pat.ncaps).filterMap fun i =>
              if p.pat.names[i + 1]? == some (some nm) then some (i + 1) else none
            capVal s (idxs.findSome? fun i => r.caps[i]?.join)
          else none
        getSubstitution matched s position captures named tmpl
    if position ≥ next then
      acc := acc ++ s.extract next position ++ replacement
      next := position + matched.size
  if next ≥ s.size then return .str acc
  return .str (acc ++ s.extract next s.size)

def toUint32 (v : Val) : JS Nat := do
  let f ← toNum v
  if f.isNaN || f.isInf then return 0
  let t := if f < 0 then -((-f).floorK) else f.floorK
  if t.abs ≥ 9007199254740992.0 then unsup "ToUint32 of a large number"
  let n : Int := if t < 0 then -((-t).toUInt64.toNat : Int) else t.toUInt64.toNat
  return (n % 4294967296).toNat

/-- RegExp.prototype[@@split]. With the `y` flag V8 follows the specification (a sticky splitter
tried at each position); otherwise it searches from each position, which differs only in where a
`u` search may start (see `search`). -/
def regexSplit (pat : Pattern) (fl : RxFlags) (s : Str) (limit : Val) : JS Val := do
  let lim ← if limit matches .undef then pure 4294967295 else toUint32 limit
  if lim == 0 then return ← newArray #[]
  let p ← prepareJS pat fl s
  if s.isEmpty then
    let z ← search p 0 true
    return ← newArray (if z.isSome then #[] else #[.str s])
  let mut out : Array Val := #[]
  let mut prev := 0
  let mut q := 0
  for _ in [0:2 * s.size + 2] do
    if q ≥ s.size then break
    let z ← search p q fl.y
    match z with
    | none => if fl.y then q := advanceIndex s q fl.u else break
    | some r =>
      if r.start ≥ s.size then break
      let e := min r.stop s.size
      if e == prev && (fl.y || e == q) then q := advanceIndex s q fl.u
      else
        out := out.push (.str (s.extract prev r.start))
        if out.size == lim then return ← newArray out
        prev := e
        for i in [1:p.pat.ncaps + 1] do
          out := out.push (capVal s (r.caps[i]?.join))
          if out.size == lim then return ← newArray out
        q := prev
  out := out.push (.str (s.extract prev s.size))
  newArray out

/-- RegExp.prototype[@@match]. -/
def regexMatch (a : Ref) (pat : Pattern) (fl : RxFlags) (s : Str) : JS Val := do
  let p ← prepareJS pat fl s
  if !fl.g then
    return ← match ← execOn a p with
      | some r => resultArray p r
      | none => pure .null
  putProp (.ref a) lastIndexKey (.num 0)
  let mut out : Array Val := #[]
  for _ in [0:s.size + 2] do
    match ← execOn a p with
    | none => break
    | some r =>
      out := out.push (.str (s.extract r.start r.stop))
      if r.stop == r.start then
        let thisIndex ← toLength (← getProp (.ref a) lastIndexKey)
        putProp (.ref a) lastIndexKey (.num (advanceIndex s thisIndex fl.u).toFloat)
  if out.isEmpty then return .null
  newArray out

/-- RegExp.prototype[@@matchAll], run to the end: an array of match results. The iteration uses a
copy of the regex, so the original's `lastIndex` is unchanged. -/
def regexMatchAll (a : Ref) (pat : Pattern) (fl : RxFlags) (s : Str) : JS Val := do
  let p ← prepareJS pat fl s
  let mut li ← toLength (← getProp (.ref a) lastIndexKey)
  let mut out : Array Val := #[]
  for _ in [0:s.size + 2] do
    let (r, set?) ← execCore p li
    if let some n := set? then li := n
    match r with
    | none => break
    | some r =>
      out := out.push (← resultArray p r)
      if !fl.g then break
      if r.stop == r.start then li := advanceIndex s li fl.u
  newArray out

def sameValue (a b : Val) : Bool :=
  match a, b with
  | .num x, .num y => (x == y && (x != 0 || (1 / x == 1 / y))) || (x.isNaN && y.isNaN)
  | .undef, .undef | .null, .null => true
  | .bool x, .bool y => x == y
  | .str x, .str y => x == y
  | .ref x, .ref y => x == y
  | _, _ => false

/-- RegExp.prototype[@@search]. -/
def regexSearch (a : Ref) (pat : Pattern) (fl : RxFlags) (s : Str) : JS Val := do
  let prev ← getProp (.ref a) lastIndexKey
  if !sameValue prev (.num 0) then putProp (.ref a) lastIndexKey (.num 0)
  let r ← execOn a (← prepareJS pat fl s)
  let cur ← getProp (.ref a) lastIndexKey
  if !sameValue cur prev then putProp (.ref a) lastIndexKey prev
  return .num (match r with | some r => r.start.toFloat | none => -1)

/-- A string method whose first argument is a regex: `replace`, `replaceAll`, `split`, `match`,
`matchAll`, `search`. `re` is the regex object's address. -/
def strRegexMethod (d : Dispatch) (s : Str) (m : String) (re : Ref) (args : Array Val) : JS Val := do
  let (pat, fl, _, _) ← regexOf re
  match m with
  | "replace" => regexReplace d re pat fl s (arg args 1)
  | "replaceAll" =>
    if !fl.g then typeError "replaceAll must be called with a global RegExp"
    regexReplace d re pat fl s (arg args 1)
  | "split" => regexSplit pat fl s (arg args 1)
  | "match" => regexMatch re pat fl s
  | "matchAll" =>
    if !fl.g then typeError "String.prototype.matchAll called with a non-global RegExp argument"
    regexMatchAll re pat fl s
  | "search" => regexSearch re pat fl s
  | _ => unsup s!"String.prototype.{m} with a regex"

end JsLean
