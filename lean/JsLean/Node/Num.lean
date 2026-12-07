import JsLean.Builtins
/-!
# Numbers: exact conversions between doubles and decimal strings

`ratToFloat` rounds an exact rational to the nearest double (ties to even), so parsing is correctly
rounded. `numberToString` is `Number::toString` (ECMA-262 6.1.6.1.20): the shortest decimal that
rounds back to the value, closest to it, even on a tie. `toRadixString` follows V8's
`DoubleToRadixCString`, which the specification leaves to the implementation.
-/
namespace JsLean.Node

-- `two52` … `numberToString` (exact Number::toString) live in `JsLean.NumberString`, which
-- the core imports for `toStr`.

def digitChar (d : Nat) : Char := if d < 10 then Char.ofNat (48 + d) else Char.ofNat (87 + d)

def nextDouble (f : Float) : Float := Float.ofBits (f.toBits + 1)

/-- V8's `DoubleToRadixCString` (radix 2–36, finite values). -/
def toRadixString (value : Float) (radix : Nat) : String := Id.run do
  let negative := value < 0
  let value := if negative then -value else value
  let r := radix.toFloat
  let mut integer := value.floorK
  let mut fraction := value - integer
  let mut delta := 0.5 * (nextDouble value - value)
  delta := max (nextDouble 0) delta
  let mut frac : Array Nat := #[]
  if fraction ≥ delta then
    for _ in [0:1100] do
      fraction := fraction * r
      delta := delta * r
      let digit := fraction.toUInt64.toNat
      frac := frac.push digit
      fraction := fraction - digit.toFloat
      if fraction > 0.5 || (fraction == 0.5 && digit % 2 == 1) then
        if fraction + delta > 1 then
          -- round up, carrying back through the written digits
          let mut carried := false
          for _ in [0:frac.size + 1] do
            match frac.back? with
            | none => integer := integer + 1; carried := true; break
            | some d =>
              frac := frac.pop
              if d + 1 < radix then frac := frac.push (d + 1); carried := true; break
          let _ := carried
          break
      if !(fraction ≥ delta) then break
  let mut ints : List Char := []
  for _ in [0:1100] do
    if integer / r ≥ 9007199254740992.0 then
      integer := integer / r
      ints := '0' :: ints
    else break
  for _ in [0:1100] do
    -- `Modulo(integer, radix)`: an exact fmod (the integer part may have a fraction by now)
    let (num, den) := toRat integer
    let rn := num - (num / (den * radix)) * den * radix
    let remainder := ratToFloat rn den
    ints := digitChar (rn / den) :: ints
    integer := (integer - remainder) / r
    if !(integer > 0) then break
  let fracStr := if frac.isEmpty then "" else "." ++ String.ofList (frac.toList.map digitChar)
  return (if negative then "-" else "") ++ String.ofList ints ++ fracStr

/-! ## Parsing -/

def isDecDigit (c : Nat) : Bool := 48 ≤ c && c ≤ 57

/-- Digit value in radix 36, or none. -/
def digitVal (c : Nat) : Option Nat :=
  if 48 ≤ c && c ≤ 57 then some (c - 48)
  else if 97 ≤ c && c ≤ 122 then some (c - 87)
  else if 65 ≤ c && c ≤ 90 then some (c - 55)
  else none

/-- StrWhiteSpaceChar: WhiteSpace and LineTerminator. -/
def isStrWs (c : Nat) : Bool := isWs c.toUInt16

/-- The longest `StrUnsignedDecimalLiteral` prefix of `cs` from `i`: `(value, end)`, or none. -/
def decimalPrefix (cs : Array Nat) (i : Nat) : Option (Float × Nat) := Id.run do
  let inf := "Infinity".toList.map (·.toNat)
  if (cs.extract i (i + 8)).toList == inf then return some (1.0 / 0.0, i + 8)
  let mut j := i
  let mut s := 0
  let mut nd := 0
  let mut exp : Int := 0
  for _ in [0:cs.size + 1] do
    if h : j < cs.size then
      if isDecDigit cs[j] then s := s * 10 + (cs[j] - 48); nd := nd + 1; j := j + 1 else break
    else break
  let mut nf := 0
  if cs[j]? == some 46 then
    let mut k := j + 1
    for _ in [0:cs.size + 1] do
      if h : k < cs.size then
        if isDecDigit cs[k] then s := s * 10 + (cs[k] - 48); nf := nf + 1; k := k + 1 else break
      else break
    if nd + nf > 0 then j := k; exp := -(nf : Int)
  if nd + nf == 0 then return none
  if cs[j]? == some 101 || cs[j]? == some 69 then
    let mut k := j + 1
    let mut neg := false
    if cs[k]? == some 43 then k := k + 1
    else if cs[k]? == some 45 then neg := true; k := k + 1
    let st := k
    let mut ev := 0
    for _ in [0:cs.size + 1] do
      if h : k < cs.size then
        if isDecDigit cs[k] then ev := min (ev * 10 + (cs[k] - 48)) 100000000; k := k + 1 else break
      else break
    if k > st then
      j := k
      exp := exp + (if neg then -(ev : Int) else ev)
  return some (decToFloat s exp, j)

def strCodes (s : Str) : Array Nat := s.map (·.toNat)

/-- `parseFloat(string)` after ToString. -/
def parseFloatStr (s : Str) : Float := Id.run do
  let cs := strCodes s
  let mut i := 0
  for _ in [0:cs.size + 1] do
    if h : i < cs.size then
      if isStrWs cs[i] then i := i + 1 else break
    else break
  let mut neg := false
  if cs[i]? == some 43 then i := i + 1
  else if cs[i]? == some 45 then neg := true; i := i + 1
  match decimalPrefix cs i with
  | some (v, _) => return if neg then -v else v
  | none => return 0.0 / 0.0

/-- Integer digits in a power-of-two or decimal radix, exactly rounded. -/
def exactInt (ds : Array Nat) (radix : Nat) : Float :=
  let v := ds.foldl (fun a d => a * radix + d) 0
  ratToFloat v 1

/-- Other radices: V8 accumulates 32-bit parts in a double with `result * multiplier + part`, which
C++ compilers fuse into one rounding on some CPUs (arm64) and not on others (x86-64). The two agree
while the value stays below 2^53; beyond that the result depends on the machine, so `none`. -/
def otherRadixInt (ds : Array Nat) (radix : Nat) : Option Float :=
  let v := ds.foldl (fun a d => a * radix + d) 0
  if v < two53 then some v.toFloat else none

/-- `parseInt(string, radix)` after ToString of the string and ToInt32 of the radix; `none` where
the result depends on the CPU (see `otherRadixInt`). -/
def parseIntStr (s : Str) (radix : Int) : Option Float := Id.run do
  let cs := strCodes s
  let mut i := 0
  for _ in [0:cs.size + 1] do
    if h : i < cs.size then
      if isStrWs cs[i] then i := i + 1 else break
    else break
  let mut neg := false
  if cs[i]? == some 43 then i := i + 1
  else if cs[i]? == some 45 then neg := true; i := i + 1
  let mut r := radix
  let mut strip := true
  if r != 0 then
    if r < 2 || r > 36 then return some (0.0 / 0.0)
    if r != 16 then strip := false
  else r := 10
  if strip && cs[i]? == some 48 && (cs[i+1]? == some 120 || cs[i+1]? == some 88) then
    i := i + 2; r := 16
  let rn := r.toNat
  let mut ds : Array Nat := #[]
  for _ in [0:cs.size + 1] do
    if h : i < cs.size then
      match digitVal cs[i] with
      | some d => if d < rn then ds := ds.push d; i := i + 1 else break
      | none => break
    else break
  if ds.isEmpty then return some (0.0 / 0.0)
  let v? := if rn == 10 || rn == 2 || rn == 4 || rn == 8 || rn == 16 || rn == 32 then some (exactInt ds rn) else otherRadixInt ds rn
  return v?.map fun v => if neg then -v else v

/-- StringToNumber (ECMA-262 7.1.4.1.1): decimal, `0x`/`0o`/`0b`, `Infinity`, empty. -/
def stringToNumber (s : Str) : Float := Id.run do
  let cs := strCodes s
  let mut a := 0
  let mut b := cs.size
  for _ in [0:cs.size + 1] do
    if !(a < b && isStrWs cs[a]!) then break
    a := a + 1
  for _ in [0:cs.size + 1] do
    if !(b > a && isStrWs cs[b - 1]!) then break
    b := b - 1
  let t := cs.extract a b
  if t.isEmpty then return 0
  if t.size > 2 && t[0]! == 48 then
    let rdx := match t[1]! with | 120 | 88 => 16 | 111 | 79 => 8 | 98 | 66 => 2 | _ => 0
    if rdx != 0 then
      let ds := (t.extract 2 t.size).filterMap fun c => (digitVal c).filter (· < rdx)
      if ds.size != t.size - 2 then return 0.0 / 0.0
      return exactInt ds rdx
  let mut i := 0
  let mut neg := false
  if t[0]! == 43 then i := 1
  else if t[0]! == 45 then neg := true; i := 1
  match decimalPrefix t i with
  | some (v, e) => if e == t.size then return (if neg then -v else v) else return 0.0 / 0.0
  | none => return 0.0 / 0.0

/-- ToIntegerOrInfinity. -/
def toIntegerOrInf (f : Float) : Float :=
  if f.isNaN then 0 else if f.isInf then f else if f < 0 then -((-f).floorK) else f.floorK

/-- ToInt32 as an `Int`. -/
def toInt32 (f : Float) : Int :=
  if f.isNaN || f.isInf then 0 else
  let t := toIntegerOrInf f
  let (num, den) := toRat t.abs
  let n : Int := if t < 0 then -((num / den : Nat) : Int) else ((num / den : Nat) : Int)
  let m := n % 4294967296
  if m ≥ 2147483648 then m - 4294967296 else m

end JsLean.Node
