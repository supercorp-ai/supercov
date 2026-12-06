import JsLean.Regex.Syntax
import JsLean.Regex.CaseTables
/-!
# The backtracking matcher

Continuation-passing matchers as in ECMAScript 22.2.2 (pattern semantics), with a direction for
lookbehind. Every step spends from a budget; running out (or nesting too deep) is reported, never
guessed. Greedy and lazy repetition of a single character set is done by counting, which is the
same result as `RepeatMatcher` (no captures inside, each iteration consumes one character).
-/
namespace JsLean.Regex

/-! ## Case tables -/

def decodePairs (s : String) : Array (Nat × Nat) :=
  let hexNat := fun (t : String) => t.foldl (fun a c => a * 16 + hexVal c.toNat) 0
  (s.splitOn ",").toArray.filterMap fun p =>
    match p.splitOn ":" with
    | [a, b] => some (hexNat a, hexNat b)
    | _ => none

def nonUnicodeCase : Array (Nat × Nat) := decodePairs nonUnicodeCaseData
def unicodeCase : Array (Nat × Nat) := decodePairs unicodeCaseData

def swapSort (xs : Array (Nat × Nat)) : Array (Nat × Nat) :=
  (xs.map fun (a, b) => (b, a)).qsort (fun x y => x.1 < y.1 || (x.1 == y.1 && x.2 < y.2))

def nonUnicodeInverse : Array (Nat × Nat) := swapSort nonUnicodeCase
def unicodeInverse : Array (Nat × Nat) := swapSort unicodeCase

/-- First index whose key is `≥ k` in an array sorted by key. -/
def lowerBound (xs : Array (Nat × Nat)) (k : Nat) : Nat := Id.run do
  let mut lo := 0
  let mut hi := xs.size
  for _ in [0:64] do
    if lo < hi then
      let mid := (lo + hi) / 2
      if xs[mid]!.1 < k then lo := mid + 1 else hi := mid
  return lo

def lookupPair (xs : Array (Nat × Nat)) (k : Nat) : Option Nat :=
  let i := lowerBound xs k
  match xs[i]? with
  | some (a, b) => if a == k then some b else none
  | none => none

/-- Canonicalize (22.2.2.7.3); the identity unless ignoring case. -/
def canon (u ic : Bool) (c : Nat) : Nat :=
  if !ic then c else (lookupPair (if u then unicodeCase else nonUnicodeCase) c).getD c

/-- Every character whose canonical form is that of `c`. -/
def caseVariants (u : Bool) (c : Nat) : List Nat := Id.run do
  let k := canon u true c
  let inv := if u then unicodeInverse else nonUnicodeInverse
  let mut out : List Nat := [c]
  if k != c && canon u true k == k then out := k :: out
  let mut i := lowerBound inv k
  for _ in [0:inv.size] do
    let some (a, b) := inv[i]? | break
    if a != k then break
    if b != c then out := b :: out
    i := i + 1
  return out

/-! ## Character sets -/

def isLineTerminator (c : Nat) : Bool := c == 0x0A || c == 0x0D || c == 0x2028 || c == 0x2029

def isWhite (c : Nat) : Bool :=
  c == 9 || c == 10 || c == 11 || c == 12 || c == 13 || c == 32 || c == 0xA0 || c == 0x1680 ||
  (0x2000 ≤ c && c ≤ 0x200A) || c == 0x2028 || c == 0x2029 || c == 0x202F || c == 0x205F ||
  c == 0x3000 || c == 0xFEFF

def isBasicWord (c : Nat) : Bool := isAsciiLetter c || isDigit c || c == 95

/-- Local flags: ignoreCase, multiline, dotAll (modifiers change them inside a group). -/
structure LFlags where
  i : Bool
  m : Bool
  s : Bool

/-- `WordCharacters(rer)`: with `u`/`v` and `i`, also characters that fold to a basic word character. -/
def isWordChar (u : Bool) (fl : LFlags) (c : Nat) : Bool :=
  isBasicWord c || (fl.i && isBasicWord (canon u true c))

def escHas (u : Bool) (fl : LFlags) : CEsc → Nat → Bool
  | .digit, c => isDigit c
  | .word, c => isWordChar u fl c
  | .space, c => isWhite c

def itemHas (u : Bool) (fl : LFlags) (c : Nat) : CItem → Bool
  | .range lo hi => lo ≤ c && c ≤ hi
  | .esc e neg => escHas u fl e c != neg

/-- Whether character `ch` matches a class (before negation): some member has its canonical form. -/
def classHas (u : Bool) (fl : LFlags) (items : Array CItem) (ch : Nat) : Bool :=
  if fl.i then (caseVariants u ch).any fun a => items.any (itemHas u fl a)
  else items.any (itemHas u fl ch)

/-- The two halves of a surrogate pair when a `u` match starts between them (see `JsLean.attempt`):
not characters, so no atom matches them. -/
def splitLead : Nat := 0x110000
def splitTrail : Nat := 0x110001

/-- The single-character predicate of a character-set atom. -/
def charPred (u : Bool) (fl : LFlags) : Node → Option (Nat → Bool)
  | .char c => some fun ch => ch < splitLead && (if fl.i then canon u true ch == canon u true c else ch == c)
  | .dot => some fun ch => ch < splitLead && (fl.s || !isLineTerminator ch)
  | .cls items neg => some fun ch => ch < splitLead && classHas u fl items ch != neg
  | _ => none

/-! ## Matcher state and budget -/

structure MState where
  pos : Nat
  /-- Captures by group number; index 0 unused. -/
  caps : Array (Option (Nat × Nat))
  deriving Inhabited

/-- Steps left; `throw ()` when the budget is spent. -/
abbrev M := ExceptT Unit (StateM Nat)

abbrev Cont := MState → M (Option MState)
abbrev Matcher := MState → Cont → M (Option MState)

def tick : M Unit := do
  let n ← get
  if n == 0 then throw () else set (n - 1)

structure Env where
  inp : Array Nat
  u : Bool
  /-- Nesting limit for repetition (the native stack). -/
  depth : Nat

def clearCaps (caps : Array (Option (Nat × Nat))) (from_ count : Nat) : Array (Option (Nat × Nat)) := Id.run do
  let mut c := caps
  for k in [from_ + 1 : from_ + count + 1] do c := c.set! k none
  return c

/-- `RepeatMatcher` (22.2.2.3.1). -/
def repeatM (m : Matcher) (greedy : Bool) (pi pc : Nat) :
    Nat → Nat → Option Nat → MState → Cont → M (Option MState)
  | 0, _, _, _, _ => throw ()
  | f + 1, mn, mx, x, c => do
    tick
    if mx == some 0 then return ← c x
    let d : Cont := fun y => do
      if mn == 0 && y.pos == x.pos then return none
      repeatM m greedy pi pc f (mn - 1) (mx.map (· - 1)) y c
    let xr := { x with caps := clearCaps x.caps pi pc }
    if mn != 0 then return ← m xr d
    if !greedy then
      match ← c x with
      | some r => return some r
      | none => m xr d
    else
      match ← m xr d with
      | some r => return some r
      | none => c x

/-- Repetition of a single-character predicate: count, then try the continuation. -/
def repeatChar (env : Env) (fwd : Bool) (p : Nat → Bool) (mn : Nat) (mx : Option Nat) (greedy : Bool) :
    Matcher := fun x c => do
  let avail := if fwd then env.inp.size - x.pos else x.pos
  let lim := match mx with | some m => min m avail | none => avail
  let at_ := fun (j : Nat) => if fwd then env.inp[x.pos + j]! else env.inp[x.pos - j - 1]!
  let move := fun (j : Nat) => if fwd then x.pos + j else x.pos - j
  if greedy then
    let mut k := 0
    for j in [0:lim] do
      tick
      if p (at_ j) then k := j + 1 else break
    if k < mn then return none
    for t in [0:k - mn + 1] do
      tick
      match ← c { x with pos := move (k - t) } with
      | some r => return some r
      | none => pure ()
    return none
  else
    if mn > lim then return none
    for j in [0:mn] do
      tick
      if !p (at_ j) then return none
    let mut j := mn
    for _ in [0:lim - mn + 1] do
      tick
      match ← c { x with pos := move j } with
      | some r => return some r
      | none => pure ()
      if j < lim && p (at_ j) then j := j + 1 else return none
    return none

def charMatcher (env : Env) (fwd : Bool) (p : Nat → Bool) : Matcher := fun x c => do
  tick
  if fwd then
    if h : x.pos < env.inp.size then
      if p env.inp[x.pos] then c { x with pos := x.pos + 1 } else return none
    else return none
  else
    if x.pos == 0 then return none
    if p env.inp[x.pos - 1]! then c { x with pos := x.pos - 1 } else return none

def backrefMatcher (env : Env) (fl : LFlags) (fwd : Bool) (idxs : List Nat) : Matcher := fun x c => do
  tick
  let cap := idxs.findSome? fun i => x.caps[i]?.join
  -- V8 (`u` mode): a backreference may not end inside a surrogate pair, even an empty one
  let midPair := fun (pos : Nat) => pos > 0 && env.inp[pos - 1]? == some splitLead
  match cap with
  | none => if midPair x.pos then return none else c x
  | some (s, e) =>
    let len := e - s
    if fwd then
      if x.pos + len > env.inp.size then return none
    else if len > x.pos then return none
    let g := if fwd then x.pos else x.pos - len
    for i in [0:len] do
      tick
      if canon env.u fl.i env.inp[s + i]! != canon env.u fl.i env.inp[g + i]! then return none
    let pos := if fwd then x.pos + len else x.pos - len
    if midPair pos then return none
    c { x with pos }

def compile (env : Env) (fl : LFlags) (fwd : Bool) : Node → Matcher
  | .empty => fun x c => c x
  | .char ch => charMatcher env fwd ((charPred env.u fl (.char ch)).getD fun _ => false)
  | .dot => charMatcher env fwd ((charPred env.u fl .dot).getD fun _ => false)
  | .cls items neg => charMatcher env fwd ((charPred env.u fl (.cls items neg)).getD fun _ => false)
  | .seq a b =>
    let ma := compile env fl fwd a
    let mb := compile env fl fwd b
    if fwd then fun x c => ma x (fun y => mb y c) else fun x c => mb x (fun y => ma y c)
  | .alt a b =>
    let ma := compile env fl fwd a
    let mb := compile env fl fwd b
    fun x c => do
      match ← ma x c with
      | some r => return some r
      | none => mb x c
  | .group idx n =>
    let m := compile env fl fwd n
    fun x c => m x fun y =>
      let r := if fwd then (x.pos, y.pos) else (y.pos, x.pos)
      c { y with caps := y.caps.set! idx (some r) }
  | .backref idxs => backrefMatcher env fl fwd idxs
  | .bol => fun x c => do
    if x.pos == 0 || (fl.m && isLineTerminator env.inp[x.pos - 1]!) then c x else return none
  | .eol => fun x c => do
    if x.pos == env.inp.size || (fl.m && isLineTerminator env.inp[x.pos]!) then c x else return none
  | .wordB neg => fun x c => do
    let a := x.pos > 0 && isWordChar env.u fl env.inp[x.pos - 1]!
    let b := x.pos < env.inp.size && isWordChar env.u fl env.inp[x.pos]!
    if (a != b) != neg then c x else return none
  | .look behind neg n =>
    let m := compile env fl (!behind) n
    fun x c => do
      tick
      let r ← m x (fun y => return some y)
      if neg then
        if r.isSome then return none else c x
      else
        match r with
        | none => return none
        | some y => c { x with caps := y.caps }
  | .rep mn mx greedy pi pc n =>
    match charPred env.u fl n with
    | some p => repeatChar env fwd p mn mx greedy
    | none =>
      let m := compile env fl fwd n
      fun x c => repeatM m greedy pi pc env.depth mn mx x c
  | .mods i m s n =>
    compile env { i := i.getD fl.i, m := m.getD fl.m, s := s.getD fl.s } fwd n

end JsLean.Regex
