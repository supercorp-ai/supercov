/-!
# Number::toString, exactly

Shortest round-trip decimal digits of a double (ECMA-262 §6.1.6.1.20), with the exact rational
conversions it needs. Pure arithmetic with no JsLean dependency, so the core's `toStr` uses it.
Moved here from `JsLean.Node.Num` (same names, same namespace).
-/
namespace JsLean.Node

def two52 : Nat := 2 ^ 52
def two53 : Nat := 2 ^ 53

/-- A finite positive double as `m * 2^e`. -/
def decode (f : Float) : Nat × Int :=
  let bits := f.toBits.toNat
  let be := (bits / two52) % 2048
  let m := bits % two52
  if be == 0 then (m, -1074) else (m + two52, (be : Int) - 1075)

def pow2 (e : Int) : Nat := 2 ^ e.toNat

/-- The double nearest to `num / den` (ties to even); `num, den > 0`. -/
def ratToFloat (num den : Nat) : Float := Id.run do
  if num == 0 then return 0
  let quot := fun (e : Int) =>
    if e ≥ 0 then let d := den * pow2 e; (num / d, num % d, d)
    else let n := num * pow2 (-e); (n / den, n % den, den)
  let mut e : Int := (Nat.log2 num : Int) - (Nat.log2 den : Int) - 52
  let (q0, _, _) := quot e
  if q0 < two52 then e := e - 1
  if e < -1074 then e := -1074
  let (q, r, d) := quot e
  let mut q := q
  if 2 * r > d || (2 * r == d && q % 2 == 1) then q := q + 1
  if q == two53 then q := two52; e := e + 1
  if q ≥ two52 && e > 971 then return 1.0 / 0.0
  if q < two52 then return Float.ofBits q.toUInt64
  return Float.ofBits (((e + 1075).toNat * two52 + (q - two52)).toUInt64)

/-- `s * 10^k` as the nearest double. -/
def decToFloat (s : Nat) (k : Int) : Float :=
  if s == 0 then 0
  else
    let digits := (toString s).length
    if k + digits > 400 then 1.0 / 0.0
    else if k + digits < -400 then 0
    else if k ≥ 0 then ratToFloat (s * 10 ^ k.toNat) 1 else ratToFloat s (10 ^ (-k).toNat)

/-- Exact rational of a finite positive double: `(num, den)`. -/
def toRat (f : Float) : Nat × Nat :=
  let (m, e) := decode f
  if e ≥ 0 then (m * pow2 e, 1) else (m, pow2 (-e))

/-- Shortest round-trip digits of a finite positive double: `(digits, n)` with value
`0.digits × 10^n`. -/
def shortest (x : Float) : Nat × Nat × Int := Id.run do
  let (num, den) := toRat x
  -- n with 10^(n-1) ≤ x < 10^n
  let mut n : Int := (toString (num / den)).length
  if num < den then
    -- x < 1: count leading zeros
    let mut t : Nat := 0
    -- x ≥ 5e-324, so t < 330 (a bounded `for`, not `while`, so the kernel can evaluate it)
    for _ in [0:400] do
      if num * 10 ^ (t + 1) < den then t := t + 1 else break
    n := -(t : Int)
  let scaled := fun (k : Nat) => -- x * 10^(k-n) as num'/den'
    let p : Int := (k : Int) - n
    if p ≥ 0 then (num * 10 ^ p.toNat, den) else (num, den * 10 ^ (-p).toNat)
  for k in [1:18] do
    let (a, b) := scaled k
    let lo := a / b
    let exact := a % b == 0
    let cands := if exact then [lo] else [lo, lo + 1]
    let ok := cands.filter fun s => s > 0 && decToFloat s (n - k) == x
    if ok.isEmpty then continue
    -- closest to x, then even: compare |s*b - a|
    let dist := fun (s : Nat) => if s * b ≥ a then s * b - a else a - s * b
    let best := ok.foldl (fun acc s =>
      if dist s < dist acc || (dist s == dist acc && s % 2 == 0) then s else acc) ok.head!
    if best == 10 ^ k then return (10 ^ (k - 1), k, n + 1)
    return (best, k, n)
  return (0, 1, 1)

/-- `Number::toString(x)` in radix 10. -/
def numberToString (x : Float) : String :=
  if x.isNaN then "NaN"
  else if x == 0 then "0"
  else if x.isInf then (if x > 0 then "Infinity" else "-Infinity")
  else Id.run do
    let neg := x < 0
    let (s, k, n) := shortest (if neg then -x else x)
    let ds := toString s
    let zeros := fun (c : Nat) => String.ofList (List.replicate c '0')
    let body :=
      if (k : Int) ≤ n && n ≤ 21 then ds ++ zeros (n.toNat - k)
      else if 0 < n && n ≤ 21 then (ds.take n.toNat).toString ++ "." ++ (ds.drop n.toNat).toString
      else if -6 < n && n ≤ 0 then "0." ++ zeros (-n).toNat ++ ds
      else
        let e := n - 1
        let es := (if e ≥ 0 then "+" else "-") ++ toString e.natAbs
        if k == 1 then ds ++ "e" ++ es
        else (ds.take 1).toString ++ "." ++ (ds.drop 1).toString ++ "e" ++ es
    return (if neg then "-" else "") ++ body

end JsLean.Node
