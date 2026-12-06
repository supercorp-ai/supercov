import JsLean.Node.Path
import JsLean.Node.Text
/-!
# `util.inspect` and `util.format` basics

Follows Node 24's `lib/internal/util/inspect.js` with the default options (`depth` 2, `compact` 3,
`breakLength` 80) for primitives, plain objects and arrays. Everything else (class instances,
functions, errors, Maps, Buffers, URLs, cycles, arrays long enough to be grouped, objects with
accessors or another prototype) is `unsup`.
-/
namespace JsLean.Node

/-- `meta[c]` for the characters `strEscape` escapes. -/
def metaEsc (c : Nat) : String :=
  match c with
  | 8 => "\\b" | 9 => "\\t" | 10 => "\\n" | 12 => "\\f" | 13 => "\\r"
  | 39 => "\\'" | 92 => "\\\\"
  | _ =>
    let h := (Nat.toDigits 16 c).map Char.toUpper
    "\\x" ++ String.ofList (List.replicate (2 - h.length) '0' ++ h)

/-- `strEscape`: picks the quote and escapes control characters, the backslash, the quote and lone
surrogates. -/
def strEscape (s : Str) : Str := Id.run do
  let has := fun (c : UInt16) => s.contains c
  -- 39 = single quote is escaped; -1 = double quotes; -2 = backticks
  let mut q : Int := 39
  if has 39 then
    if !has 34 then q := -1
    else if !has 96 && !(s.toList.zip (s.toList.drop 1)).any (fun (a, b) => a == 36 && b == 123) then q := -2
  let mut out : Str := #[]
  let mut i := 0
  for _ in [0:s.size] do
    if i ≥ s.size then break
    let p := s[i]!.toNat
    if (p : Int) == q || p == 92 || p < 32 || (p > 126 && p < 160) then
      out := out ++ S (metaEsc p)
    else if 0xD800 ≤ p && p ≤ 0xDFFF then
      if p ≤ 0xDBFF && i + 1 < s.size && 0xDC00 ≤ s[i+1]!.toNat && s[i+1]!.toNat ≤ 0xDFFF then
        out := out.push s[i]! |>.push s[i+1]!
        i := i + 2
        continue
      out := out ++ S ("\\u" ++ String.ofList (Nat.toDigits 16 p))
    else out := out.push s[i]!
    i := i + 1
  let qc : UInt16 := if q == -1 then 34 else if q == -2 then 96 else 39
  return #[qc] ++ out ++ #[qc]

def formatNum (f : Float) : Str :=
  if f == 0 && f.toBits != 0 then S "-0" else S (numberToString f)

def spaces (n : Nat) : Str := Array.replicate n 32

def formatPrimStr (s : Str) (indent : Nat) : JS Str := do
  if s.size > 10000 then unsup "inspect of a string longer than maxStringLength"
  if s.size > 16 && (s.size : Int) > 80 - (indent : Int) - 4 then
    -- split after each line feed
    let mut pieces : Array Str := #[]
    let mut cur : Str := #[]
    for u in s do
      cur := cur.push u
      if u == 10 then pieces := pieces.push cur; cur := #[]
    if !cur.isEmpty then pieces := pieces.push cur
    let sep := S " +\n" ++ spaces (indent + 2)
    return (pieces.map strEscape).foldl (fun acc p => if acc.isEmpty then p else acc ++ sep ++ p) #[]
  return strEscape s

def isIdentKey (k : Str) : Bool :=
  k.size > 0 &&
  (let c := k[0]!.toNat; (65 ≤ c && c ≤ 90) || (97 ≤ c && c ≤ 122) || c == 95) &&
  k.all fun u => let c := u.toNat; (65 ≤ c && c ≤ 90) || (97 ≤ c && c ≤ 122) || c == 95 || (48 ≤ c && c ≤ 57)

def keyName (k : Str) : Str :=
  if isIdentKey k then (if k == S "__proto__" then S "['__proto__']" else k) else strEscape k

/-- An inspectable object: its elements (arrays) or ordered own properties (plain objects). -/
inductive Shape where
  | arr (xs : Array Val)
  | obj (ps : Array (Key × Val))

def shapeOf (o : Obj) : JS Shape := do
  if o.proto.isSome || !o.hidden.isEmpty || !o.privs.isEmpty then unsup "inspect of an object with a prototype or hidden properties"
  match o.kind with
  | .array =>
    let xs := arrayElems o
    if xs.size != o.props.size then unsup "inspect of an array with extra properties"
    for h : i in [0:o.props.size] do
      if o.props[i].1 != keyOfNat i then unsup "inspect of a sparse array"
    return .arr xs
  | .plain => return .obj (orderProps o.props)
  | _ => unsup "inspect of this kind of object"

def joinStrs (xs : Array Str) (sep : Str) : Str := Id.run do
  let mut out : Str := #[]
  for h : i in [0:xs.size] do
    if i > 0 then out := out ++ sep
    out := out ++ xs[i]
  return out

/-- `getStringWidth(s, false)` for ASCII text; wider characters need ICU's tables. -/
def asciiWidth (s : Str) : JS Nat := do
  let mut w := 0
  for u in s do
    if u.toNat ≥ 127 then unsup "inspect grouping of non-ASCII entries (ICU string width)"
    if u.toNat ≥ 32 then w := w + 1
  return w

def jsRound (x : Float) : Float := let f := x.floorK; if x - f ≥ 0.5 then f + 1 else f

def padTo (s : Str) (n : Nat) (start : Bool) : Str :=
  if s.size ≥ n then s else if start then spaces (n - s.size) ++ s else s ++ spaces (n - s.size)

/-- `groupArrayElements` (no `maxArrayLength` cut: longer arrays are `unsup`). `isNum i` says whether
`value[i]` is a number. -/
def groupArrayElements (output : Array Str) (indent : Nat) (isNum : Nat → Bool) : JS (Array Str) := do
  let outputLength := output.size
  let sep := 2
  let mut dataLen : Array Nat := #[]
  let mut totalLength := 0
  let mut maxLength := 0
  for o in output do
    let len ← asciiWidth o
    dataLen := dataLen.push len
    totalLength := totalLength + len + sep
    if maxLength < len then maxLength := len
  let actualMax := maxLength + sep
  if actualMax * 3 + indent < 80 && (totalLength.toFloat / actualMax.toFloat > 5 || maxLength ≤ 6) then
    let averageBias := Float.sqrt (actualMax.toFloat - totalLength.toFloat / output.size.toFloat)
    let biasedMax := max (actualMax.toFloat - 3 - averageBias) 1
    let c1 := jsRound (Float.sqrt (2.5 * biasedMax * outputLength.toFloat) / biasedMax)
    let c2 := ((80 - indent : Int).toNat / actualMax : Nat)
    let columns := min (min c1 c2.toFloat) 12 |>.toUInt64.toNat
    if columns ≤ 1 then return output
    let mut maxLineLength : Array Nat := #[]
    for i in [0:columns] do
      let mut m := 0
      let mut j := i
      for _ in [0:output.size] do
        if j ≥ output.size then break
        if dataLen[j]! > m then m := dataLen[j]!
        j := j + columns
      maxLineLength := maxLineLength.push (m + sep)
    let padStart := (List.range output.size).all isNum
    let mut tmp : Array Str := #[]
    let mut i := 0
    for _ in [0:outputLength] do
      if i ≥ outputLength then break
      let mx := min (i + columns) outputLength
      let mut str : Str := #[]
      let mut j := i
      for _ in [0:columns] do
        if j ≥ mx - 1 then break
        let padding := maxLineLength[j - i]! + output[j]!.size - dataLen[j]!
        str := str ++ padTo (output[j]! ++ S ", ") padding padStart
        j := j + 1
      if padStart then
        let padding := maxLineLength[j - i]! + output[j]!.size - dataLen[j]! - sep
        str := str ++ padTo output[j]! padding true
      else str := str ++ output[j]!
      tmp := tmp.push str
      i := i + columns
    return tmp
  return output

/-- `reduceToSingleString` with `compact` 3 and `breakLength` 80 (no base). -/
def reduceToSingle (output0 : Array Str) (open_ close : Str) (isArr : Bool) (isNum : Nat → Bool) (indent rt cd : Nat) : JS Str := do
  let entries := output0.size
  let output ← if isArr && entries > 6 then groupArrayElements output0 indent isNum else pure output0
  if (cd : Int) - rt < 3 && entries == output.size then
    let start := output.size + indent + open_.size + 10
    let mut total := output.size + start
    let mut below : Bool := decide (total + output.size ≤ 80)
    if below then
      for o in output do
        total := total + o.size
        if total > 80 then below := false; break
    if below then
      let joined := joinStrs output (S ", ")
      if !joined.contains 10 then return open_ ++ #[32] ++ joined ++ #[32] ++ close
  let ind := #[10] ++ spaces indent
  return open_ ++ ind ++ S "  " ++ joinStrs output (#[44] ++ ind ++ S "  ") ++ ind ++ close

/-- `formatValue`: returns the text and the updated `ctx.currentDepth`. -/
partial def inspectVal (v : Val) (depth : Nat) (showHidden : Bool) (rt indent cd : Nat) (seen : Array Ref) : JS (Str × Nat) := do
  match v with
  | .undef => return (S "undefined", cd)
  | .null => return (S "null", cd)
  | .bool b => return (S (if b then "true" else "false"), cd)
  | .num f => return (formatNum f, cd)
  | .str s => return (← formatPrimStr s indent, cd)
  | .ext _ => unsup "inspect of an import"
  | .ref a =>
    if seen.contains a then unsup "inspect of a circular structure"
    let o ← load a
    let sh ← shapeOf o
    let (isArr, n) := match sh with | .arr xs => (true, xs.size) | .obj ps => (false, ps.size)
    if n == 0 && !(isArr && showHidden) then return (S (if isArr then "[]" else "{}"), cd)
    if rt > depth then return (S (if isArr then "[Array]" else "[Object]"), cd)
    let rt := rt + 1
    let mut cd := rt
    let seen := seen.push a
    let mut output : Array Str := #[]
    match sh with
    | .arr xs =>
      if xs.size > 100 then unsup "inspect of an array longer than maxArrayLength"
      for x in xs do
        let (s, cd') ← inspectVal x depth showHidden rt (indent + 2) cd seen
        cd := cd'
        output := output.push s
      if showHidden then
        output := output.push (S "[length]: " ++ formatNum xs.size.toFloat)
    | .obj ps =>
      for (k, x) in ps do
        let (s, cd') ← inspectVal x depth showHidden rt (indent + 2) cd seen
        cd := cd'
        output := output.push (keyName k ++ S ": " ++ s)
    let isNum := fun (i : Nat) => match sh with
      | .arr xs => (match xs[i]? with | some (.num _) => true | _ => false)
      | .obj _ => false
    let r ← reduceToSingle output (S (if isArr then "[" else "{")) (S (if isArr then "]" else "}")) isArr isNum indent rt cd
    return (r, cd)

def inspectWith (v : Val) (depth : Nat) (showHidden : Bool) : JS Str := do
  return (← inspectVal v depth showHidden 0 0 0 #[]).1

/-- `JSON.stringify` for the values `inspect` handles (`none` is `undefined`). -/
partial def jsonOf (v : Val) (seen : Array Ref) : JS (Option Str) := do
  match v with
  | .undef => return none
  | .null => return some (S "null")
  | .bool b => return some (S (if b then "true" else "false"))
  | .num f => return some (if f.isNaN || f.isInf then S "null" else S (numberToString f))
  | .str s => return some (jsonQuote s)
  | .ext _ => unsup "JSON.stringify of an import"
  | .ref a =>
    if seen.contains a then unsup "JSON.stringify of a circular structure"
    let o ← load a
    let seen := seen.push a
    match ← shapeOf o with
    | .arr xs =>
      let parts ← xs.mapM fun x => do return (← jsonOf x seen).getD (S "null")
      return some (#[91] ++ joinStrs parts #[44] ++ #[93])
    | .obj ps =>
      if ps.any (·.1 == S "toJSON") then unsup "JSON.stringify with toJSON"
      let mut parts : Array Str := #[]
      for (k, x) in ps do
        if let some s ← jsonOf x seen then parts := parts.push (jsonQuote k ++ #[58] ++ s)
      return some (#[123] ++ joinStrs parts #[44] ++ #[125])

/-- `ToString`, for primitives, plain objects (`[object Object]`) and arrays (`join`). -/
partial def primStrD (v : Val) (seen : Array Ref) : JS Str := do
  match v with
  | .undef => return S "undefined"
  | .null => return S "null"
  | .bool b => return S (if b then "true" else "false")
  | .num f => return S (numberToString f)
  | .str s => return s
  | .ref a =>
    if seen.contains a then unsup "ToString of a cyclic array"
    let o ← load a
    if o.props.any (fun (k, _) => k == S "toString" || k == S "valueOf") then unsup "ToString of an object with its own toString or valueOf"
    match ← shapeOf o with
    | .obj _ => return S "[object Object]"
    | .arr xs =>
      let parts ← xs.mapM fun x => match x with
        | .undef | .null => pure #[]
        | _ => primStrD x (seen.push a)
      return joinStrs parts #[44]
  | _ => unsup "ToString of an import"

def primStr (v : Val) : JS Str := primStrD v #[]

def primNum (v : Val) : JS Float := do
  match v with
  | .undef => return (0.0 / 0.0)
  | .null => return 0
  | .bool b => return if b then 1 else 0
  | .num f => return f
  | .str s => return stringToNumber s
  | .ref _ => return stringToNumber (← primStr v)
  | _ => unsup "ToNumber of an import"

/-- `util.format(...args)`. -/
def utilFormat (args : Array Val) : JS Str := do
  let mut a := 0
  let mut str : Str := #[]
  let mut join : Str := #[]
  if let some (Val.str first) := args[0]? then
    if args.size == 1 then return first
    let mut lastPos := 0
    let mut i := 0
    for _ in [0:first.size] do
      if first.size == 0 || i ≥ first.size - 1 then break
      if first[i]! == 37 then
        i := i + 1
        let nextChar := first[i]!.toNat
        if a + 1 != args.size then
          let mut tempStr : Option Str := none
          match nextChar with
          | 115 => -- s
            a := a + 1
            let t := args[a]!
            tempStr ← match t with
              | .num f => pure (some (formatNum f))
              | .ref r => do
                let o ← load r
                if o.props.any (·.1 == S "toString") then unsup "%s of an object with its own toString"
                pure (some (← inspectWith t 0 false))
              | _ => do pure (some (← primStr t))
          | 106 => -- j
            a := a + 1
            tempStr := some ((← jsonOf args[a]! #[]).getD (S "undefined"))
          | 100 => -- d
            a := a + 1
            tempStr := some (formatNum (← primNum args[a]!))
          | 79 => -- O
            a := a + 1
            tempStr := some (← inspectWith args[a]! 2 false)
          | 111 => -- o
            a := a + 1
            tempStr := some (← inspectWith args[a]! 4 true)
          | 105 => -- i
            a := a + 1
            match parseIntStr (← primStr args[a]!) 0 with
            | some f => tempStr := some (formatNum f)
            | none => unsup "parseInt beyond 2^53"
          | 102 => -- f
            a := a + 1
            tempStr := some (formatNum (parseFloatStr (← primStr args[a]!)))
          | 99 => -- c
            a := a + 1
            tempStr := some #[]
          | 37 =>
            str := str ++ first.extract lastPos i
            lastPos := i + 1
          | _ => pure ()
          if let some t := tempStr then
            if lastPos != i - 1 then str := str ++ first.extract lastPos (i - 1)
            str := str ++ t
            lastPos := i + 1
        else if nextChar == 37 then
          str := str ++ first.extract lastPos i
          lastPos := i + 1
      i := i + 1
    if lastPos != 0 then
      a := a + 1
      join := #[32]
      if lastPos < first.size then str := str ++ first.extract lastPos first.size
  for _ in [0:args.size] do
    if a ≥ args.size then break
    let v := args[a]!
    str := str ++ join
    str := str ++ (match v with | .str s => s | _ => #[]) ++ (← match v with | .str _ => pure #[] | _ => inspectWith v 2 false)
    join := #[32]
    a := a + 1
  return str

end JsLean.Node
