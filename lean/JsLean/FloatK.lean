/-!
`Float.floorK` and `Float.ceilK`: `Float.floor` and `Float.ceil` computed from operations the
kernel can evaluate (`Float.floor` is opaque to it), so proofs can evaluate code that rounds.
Exact: below 2^52 a double's integer part fits `toUInt64` and converts back exactly; from 2^52 on
(and for NaN, infinities and zeros) every double is its own floor.
-/

/-- `Float.floor`, exactly. -/
def Float.floorK (f : Float) : Float :=
  if f.isNaN || f.isInf || f.abs ≥ 4503599627370496.0 || f == 0 then f
  else
    let t := Float.ofNat f.abs.toUInt64.toNat
    if f > 0 then t
    else if t == f.abs then -t
    else -(t + 1)

/-- `Float.ceil`, exactly. -/
def Float.ceilK (f : Float) : Float := -(-f).floorK
