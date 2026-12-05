import PyLean.Core
/-!
# Text: `str` and `bytes` operations that call no Python code

Case mapping and character classes are exact for ASCII; operations that would need the Unicode
database on other characters are `unsup`.
-/
namespace PyLean

def hexDigit (n : Nat) : Char := "0123456789abcdef".toList[n % 16]!

def hex2 (n : Nat) : String := String.ofList [hexDigit (n / 16), hexDigit (n % 16)]

def natToHex (n : Nat) : String := String.ofList (Nat.toDigits 16 n)

def intToHex (i : Int) : String :=
  if i < 0 then "-" ++ natToHex i.natAbs else natToHex i.natAbs

/-- `repr(bytes)` as CPython writes it (`b'..'`, or `b".."` when that avoids escaping a quote). -/
def bytesRepr (b : Bytes) : String := Id.run do
  let hasSq := b.contains 39
  let hasDq := b.contains 34
  let q : Char := if hasSq && !hasDq then '"' else '\''
  let mut out := "b" ++ q.toString
  for u in b do
    let n := u.toNat
    if n == q.toNat || n == 92 then out := out.push '\\' |>.push (Char.ofNat n)
    else if n == 9 then out := out ++ "\\t"
    else if n == 10 then out := out ++ "\\n"
    else if n == 13 then out := out ++ "\\r"
    else if n < 32 || n ≥ 127 then out := out ++ "\\x" ++ hex2 n
    else out := out.push (Char.ofNat n)
  return out.push q

/-- `repr(str)`; characters outside ASCII need the Unicode database's printability. -/
def strRepr (s : String) : Except String String := Id.run do
  let hasSq := s.contains '\''
  let hasDq := s.contains '"'
  let q : Char := if hasSq && !hasDq then '"' else '\''
  let mut out := q.toString
  for c in s.toList do
    let n := c.toNat
    if c == q || c == '\\' then out := out.push '\\' |>.push c
    else if n == 9 then out := out ++ "\\t"
    else if n == 10 then out := out ++ "\\n"
    else if n == 13 then out := out ++ "\\r"
    else if n < 32 || n == 127 then out := out ++ "\\x" ++ hex2 n
    else if n < 127 then out := out.push c
    else if n < 0xA0 then out := out ++ "\\x" ++ hex2 n
    else return .error "repr of a str with non-ASCII characters"
  return .ok (out.push q)

/-- `float.__repr__` for the values printed exactly: integral and below 1e16. -/
def floatRepr (f : Float) : Except String String :=
  if f.isNaN then .ok "nan"
  else if f.isInf then .ok (if f > 0 then "inf" else "-inf")
  else if f.floor == f && f.abs < 1e16 then
    let n : Int := if f < 0 then -((-f).toUInt64.toNat : Int) else (f.toUInt64.toNat : Int)
    if n == 0 && (1.0 / f) < 0 then .ok "-0.0" else .ok (toString n ++ ".0")
  else .error "repr of a non-integral float"

/-! ## Character classes -/

def isAsciiSpaceB (n : Nat) : Bool := n == 32 || (9 ≤ n && n ≤ 13)

/-- `str.isspace` for one character (CPython's whitespace set). -/
def isSpaceC (c : Char) : Bool :=
  let n := c.toNat
  (9 ≤ n && n ≤ 13) || (0x1c ≤ n && n ≤ 0x20) || n == 0x85 || n == 0xa0 || n == 0x1680 ||
  (0x2000 ≤ n && n ≤ 0x200a) || n == 0x2028 || n == 0x2029 || n == 0x202f || n == 0x205f ||
  n == 0x3000

def isLowerB (n : Nat) : Bool := 97 ≤ n && n ≤ 122
def isUpperB (n : Nat) : Bool := 65 ≤ n && n ≤ 90
def isDigitB (n : Nat) : Bool := 48 ≤ n && n ≤ 57

def lowerB (u : UInt8) : UInt8 := if isUpperB u.toNat then u + 32 else u
def upperB (u : UInt8) : UInt8 := if isLowerB u.toNat then u - 32 else u

/-- `bytes.title`. -/
def titleB (b : Bytes) : Bytes := Id.run do
  let mut prev := false
  let mut out := #[]
  for u in b do
    let n := u.toNat
    if isLowerB n then
      out := out.push (if prev then u else upperB u); prev := true
    else if isUpperB n then
      out := out.push (if prev then lowerB u else u); prev := true
    else
      out := out.push u; prev := false
  return out

def asciiOnly (s : String) : Bool := s.toList.all (fun c => c.toNat < 128)

def mapAscii (f : UInt8 → UInt8) (s : String) : Except String String :=
  if asciiOnly s then .ok (String.ofList (s.toList.map fun c => Char.ofNat (f c.toNat.toUInt8).toNat))
  else .error "case mapping of non-ASCII characters"

/-! ## Sequences: search, split, strip (generic over arrays) -/

def isPrefixAt {α} [BEq α] [Inhabited α] (xs pat : Array α) (i : Nat) : Bool := Id.run do
  if i + pat.size > xs.size then return false
  for j in [0:pat.size] do
    if xs[i + j]! != pat[j]! then return false
  return true

/-- First index of `pat` in `xs[start:stop]`. -/
def findSub {α} [BEq α] [Inhabited α] (xs pat : Array α) (start stop : Nat) : Option Nat := Id.run do
  let stop := min stop xs.size
  if start > stop then return none
  if pat.size == 0 then return some start
  if pat.size > stop - start then return none
  for i in [start:stop - pat.size + 1] do
    if isPrefixAt xs pat i then return some i
  return none

def rfindSub {α} [BEq α] [Inhabited α] (xs pat : Array α) (start stop : Nat) : Option Nat := Id.run do
  let stop := min stop xs.size
  if start > stop then return none
  if pat.size > stop - start then return none
  let mut i := stop - pat.size + 1
  while i > start do
    i := i - 1
    if isPrefixAt xs pat i then return some i
  return none

def countSub {α} [BEq α] [Inhabited α] (xs pat : Array α) : Nat := Id.run do
  if pat.size == 0 then return xs.size + 1
  let mut n := 0
  let mut i := 0
  while i + pat.size ≤ xs.size do
    if isPrefixAt xs pat i then n := n + 1; i := i + pat.size else i := i + 1
  return n

/-- `split(sep, maxsplit)` with an explicit, non-empty separator. -/
def splitSep {α} [BEq α] [Inhabited α] (xs sep : Array α) (maxsplit : Int) : Array (Array α) := Id.run do
  let mut out := #[]
  let mut cur := 0
  let mut i := 0
  let mut n : Int := 0
  while i + sep.size ≤ xs.size do
    if (maxsplit < 0 || n < maxsplit) && isPrefixAt xs sep i then
      out := out.push (xs.extract cur i); i := i + sep.size; cur := i; n := n + 1
    else i := i + 1
  return out.push (xs.extract cur xs.size)

/-- `split()` on whitespace runs. -/
def splitWs {α} [Inhabited α] (isWs : α → Bool) (xs : Array α) (maxsplit : Int) : Array (Array α) := Id.run do
  let mut out := #[]
  let mut i := 0
  let mut n : Int := 0
  while i < xs.size do
    while i < xs.size && isWs xs[i]! do i := i + 1
    if i ≥ xs.size then break
    if maxsplit ≥ 0 && n ≥ maxsplit then
      -- The rest, with trailing whitespace stripped.
      let mut e := xs.size
      while e > i && isWs xs[e-1]! do e := e - 1
      out := out.push (xs.extract i e); return out
    let s := i
    while i < xs.size && !isWs xs[i]! do i := i + 1
    out := out.push (xs.extract s i); n := n + 1
  return out

def stripBy {α} [Inhabited α] (keep : α → Bool) (xs : Array α) (left right : Bool) : Array α := Id.run do
  let mut s := 0
  let mut e := xs.size
  if left then while s < e && !keep xs[s]! do s := s + 1
  if right then while e > s && !keep xs[e-1]! do e := e - 1
  return xs.extract s e

def replaceSub {α} [BEq α] [Inhabited α] (xs old new : Array α) (count : Int) : Array α := Id.run do
  if old.size == 0 then
    -- Insert `new` between all elements (and at both ends), at most `count` times.
    let mut out := #[]
    let mut n : Int := 0
    for x in xs do
      if count < 0 || n < count then out := out ++ new; n := n + 1
      out := out.push x
    if count < 0 || n < count then out := out ++ new
    return out
  let mut out := #[]
  let mut i := 0
  let mut n : Int := 0
  while i < xs.size do
    if (count < 0 || n < count) && isPrefixAt xs old i then
      out := out ++ new; i := i + old.size; n := n + 1
    else out := out.push xs[i]!; i := i + 1
  return out

/-! ## `int()` parsing -/

def digitVal (c : Nat) : Option Nat :=
  if 48 ≤ c && c ≤ 57 then some (c - 48)
  else if 97 ≤ c && c ≤ 122 then some (c - 87)
  else if 65 ≤ c && c ≤ 90 then some (c - 55)
  else none

/-- `int(text, base)` on code points (ASCII digits only: other Unicode digits are `unsup`).
`.error none` is a `ValueError`, `.error (some why)` outside the model. -/
def parseIntText (cs : List Nat) (base : Nat) : Except (Option String) Int := do
  let isWs := fun (n : Nat) => isSpaceC (Char.ofNat n)
  let cs := (cs.dropWhile isWs).reverse.dropWhile isWs |>.reverse
  if cs.any (· ≥ 128) then throw (some "int() of non-ASCII text")
  let (neg, cs) := match cs with
    | 45 :: r => (true, r) | 43 :: r => (false, r) | r => (false, r)
  let lower := cs.map fun c => if 65 ≤ c && c ≤ 90 then c + 32 else c
  let base0 := base == 0
  let (base, cs, prefixed) : Nat × List Nat × Bool := match lower with
    | 48 :: 120 :: r => if base == 16 || base == 0 then (16, r, true) else (base, cs, false)
    | 48 :: 111 :: r => if base == 8 || base == 0 then (8, r, true) else (base, cs, false)
    | 48 :: 98 :: r => if base == 2 || base == 0 then (2, r, true) else (base, cs, false)
    | _ => (if base == 0 then 10 else base, cs, false)
  -- Underscores: single, between digits (after a base prefix, one may lead).
  let cs := if prefixed then (match cs with | 95 :: r => r | r => r) else cs
  if cs.isEmpty then throw none
  let mut acc : Nat := 0
  let mut prevUnderscore := true
  for c in cs do
    if c == 95 then
      if prevUnderscore then throw none
      prevUnderscore := true
    else
      match digitVal c with
      | some v => if v < base then acc := acc * base + v; prevUnderscore := false else throw none
      | none => throw none
  if prevUnderscore then throw none
  -- `int('010', 0)` is an error (leading zeros).
  if base0 && !prefixed && cs.head? == some 48 && acc != 0 then throw none
  return if neg then -(acc : Int) else acc

end PyLean
