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
