import JsLean.Node.Path
import JsLean.Node.Text
/-!
# `util.inspect` and `util.format`

Follows Node 24's `lib/internal/util/inspect.js` with the default options (`depth` 2, `compact` 3,
`breakLength` 80): primitives, BigInts, plain objects, class instances (by the class's own `name`),
enumerable accessors (`[Getter]`, `[Setter]`, `[Getter/Setter]`), arrays, errors, `Map`, `Set`,
regular expressions, promises, and the custom inspections of `URL`, `URLSearchParams` and
`Buffer`.

An error prints as Node prints its stack: the `Error.prototype.toString` line, renamed by
`improveStack`, then its frames, then its other own keys and its `cause`. The frames' text is not
in the model (an error's `stack` is opaque), so they print as the one line `opaqueFramesLine`.
Node elides frames a cause shares with its error ("... n lines matching cause stack trace ..."),
which is frame text too, so a cause's frames print as the same line.

`unsup`: cycles, functions (no names in the model), arrays with holes, extra keys or more than
100 elements, `showHidden` (`%o`) beyond plain objects and arrays, subclasses of the built-ins,
platform objects other than the ones above. Null-prototype objects are not told apart from plain
ones in the heap, so they print as plain objects (Node prints `[Object: null prototype] {`).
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

/-- `reduceToSingleString` with `compact` 3 and `breakLength` 80; `base` goes before the braces. -/
def reduceToSingle (output0 : Array Str) (base open_ close : Str) (isArr : Bool) (isNum : Nat → Bool) (indent rt cd : Nat) : JS Str := do
  let entries := output0.size
  let output ← if isArr && entries > 6 then groupArrayElements output0 indent isNum else pure output0
  let pre : Str := if base.isEmpty then #[] else base.push 32
  if (cd : Int) - rt < 3 && entries == output.size then
    let start := output.size + indent + open_.size + base.size + 10
    let mut total := output.size + start
    let mut below : Bool := decide (total + output.size ≤ 80)
    if below then
      for o in output do
        total := total + o.size
        if total > 80 then below := false; break
    if below && base.contains 10 then below := false
    if below then
      let joined := joinStrs output (S ", ")
      if !joined.contains 10 then return pre ++ open_ ++ #[32] ++ joined ++ #[32] ++ close
  let ind := #[10] ++ spaces indent
  return pre ++ open_ ++ ind ++ S "  " ++ joinStrs output (#[44] ++ ind ++ S "  ") ++ ind ++ close

/-- `formatValue`'s indentation of a custom inspection's text: each line feed gains `n` spaces. -/
def reindent (s : Str) (n : Nat) : Str :=
  if n == 0 then s else s.foldl (fun acc u => if u == 10 then acc.push 10 ++ spaces n else acc.push u) #[]

def ownData (o : Obj) (k : String) : Option Val := (o.props.find? (·.1 == S k)).map (·.2)

def hiddenSlot (o : Obj) (k : String) : Option Slot := (o.hidden.find? (·.1 == S k)).map (·.2)

def strStarts (s p : Str) : Bool := p.size ≤ s.size && s.extract 0 p.size == p

def strEnds (s p : Str) : Bool := p.size ≤ s.size && s.extract (s.size - p.size) s.size == p

def strIncludes (s p : Str) : Bool := Id.run do
  if p.size > s.size then return false
  for i in [0:s.size - p.size + 1] do
    if s.extract i (i + p.size) == p then return true
  return false

/-- The constructor of an object whose `[[Prototype]]` is its kind's built-in one. -/
def builtinCtorName (k : Kind) : JS Str :=
  match k with
  | .plain => pure (S "Object")
  | .array => pure (S "Array")
  | .error n => pure n
  | .map _ => pure (S "Map")
  | .set _ => pure (S "Set")
  | .regex .. => pure (S "RegExp")
  | .promise .. => pure (S "Promise")
  | .native n _ => pure (S (if n.startsWith "host:" then (n.drop 5).toString else "Function"))
  | .closure .. | .classCtor .. => pure (S "Function")
  | .cell => unsup "inspect of a cell"

/-- A class's name: the constructor's own `name`. -/
def classNameOf (c : Ref) : JS Str := do
  let co ← load c
  match co.kind with
  | .classCtor .. =>
    match hiddenSlot co "name", ownData co "name" with
    | some (.data (.str s)), _ | none, some (.str s) =>
      if s.isEmpty then unsup "inspect of an instance of an anonymous class" else return s
    | _, _ => unsup "inspect of a class instance (class names are not modelled)"
  | _ => unsup "inspect of an object made by a constructor function (function names are not modelled)"

/-- `getConstructorName`: the first `constructor` up the prototype chain (`first`: `o` is the
inspected object, whose own `constructor` Node checks with `instanceof`). -/
partial def ctorNameOf (o : Obj) (first : Bool) : JS Str := do
  if o.props.any (·.1 == S "constructor") then unsup "inspect of an object with an enumerable constructor property"
  match hiddenSlot o "constructor" with
  | some (.data (.ref c)) =>
    if first then unsup "inspect of a prototype object"
    classNameOf c
  | some _ => unsup "inspect of an object whose constructor property is not a function"
  | none =>
    match o.proto with
    | some p => ctorNameOf (← load p) false
    | none => builtinCtorName o.kind

/-- A property `inspect` lists: its value, or an accessor's label (`getters` is off). -/
inductive Ent where
  | val (v : Val)
  | label (s : String)

/-- Own enumerable keys in property order (integer keys first). -/
def enumEntries (o : Obj) : JS (Array (Key × Ent)) := do
  if o.enumAt.isEmpty then return (orderProps o.props).map fun (k, v) => (k, .val v)
  let ks := o.enumKeys
  if ks.any (fun (k, _) => (arrayIndexKey k).isSome) then unsup "inspect of an object with accessors and integer keys"
  ks.mapM fun (k, v?) => match v? with
    | some v => pure (k, .val v)
    | none => match o.hidden.find? (·.1 == k) with
      | some (_, .accessor g s) =>
        pure (k, .label (if g matches .undef then "[Setter]" else if s matches .undef then "[Getter]" else "[Getter/Setter]"))
      | _ => unsup "inspect of an enumerable accessor with no slot"

/-- `name` or `message` through the prototype chain (`none`: not found). -/
partial def chainData (o : Obj) (k : String) : JS (Option Val) := do
  match ownData o k with
  | some v => return some v
  | none =>
    match hiddenSlot o k with
    | some (.data v) => return some v
    | some _ => unsup s!"inspect of an error whose {k} is an accessor"
    | none => match o.proto with
      | some p => chainData (← load p) k
      | none => return none

/-- The frames of an error's stack as `util.inspect` prints them: their text is not modelled. -/
def opaqueFramesLine : Str := S "    at <frames not modelled>"

/-- `improveStack(stack, constructor, name, '')`. -/
def improveStack (stack ctor name : Str) : Str :=
  let len := name.size
  if strEnds name (S "Error") && strStarts stack name &&
      (stack.size == len || stack[len]! == 58 || stack[len]! == 10) && name != ctor then
    if strIncludes ctor name then
      if len == 0 then ctor ++ S ": " ++ stack else ctor ++ stack.extract len stack.size
    else ctor ++ S " [" ++ name ++ S "]" ++ stack.extract len stack.size
  else stack

def hex2 (b : Nat) : Str :=
  let d := fun (n : Nat) => (if n < 10 then 48 + n else 87 + n).toUInt16
  #[d (b / 16), d (b % 16)]

def urlInspectKeys : Array String :=
  #["href", "origin", "protocol", "username", "password", "host", "hostname", "port", "pathname",
    "search", "searchParams", "hash"]

mutual

/-- `formatValue`: returns the text and the updated `ctx.currentDepth`. `rt` is `recurseTimes`. -/
partial def inspectVal (v : Val) (depth : Nat) (showHidden : Bool) (rt indent cd : Nat) (seen : Array Ref) : JS (Str × Nat) := do
  match v with
  | .undef => return (S "undefined", cd)
  | .null => return (S "null", cd)
  | .bool b => return (S (if b then "true" else "false"), cd)
  | .num f => return (formatNum f, cd)
  | .str s => return (← formatPrimStr s indent, cd)
  | .ext _ => unsup "inspect of an import"
  | .ref a =>
    let o ← load a
    if let .native "host:BigInt" #[.str d] := o.kind then return (d.push 110, cd)
    if seen.contains a then unsup "inspect of a circular structure"
    let hasKeys := !o.props.isEmpty || o.enumAccessors
    match o.kind with
    | .native "host:URL" d =>
      if showHidden then unsup "inspect of a URL with showHidden"
      if hasKeys then unsup "inspect of a URL with own properties"
      -- `depth - recurseTimes < 0` returns the URL itself, which then prints with no keys
      if rt > depth then return (S "URL {}", cd)
      -- `URL ${inspect({ href, … }, opts)}`: a fresh inspection at the full depth
      let mut ps : Array (Key × Ent × Bool) := #[]
      for k in urlInspectKeys do
        match urlGet d k with
        | some g => ps := ps.push (S k, .val (← g), true)
        | none => unsup "a URL getter"
      let (out, cd') ← fmtProps ps depth false 1 0 1 #[a]
      let s ← reduceToSingle out #[] (S "{") (S "}") false (fun _ => false) 0 1 cd'
      return (reindent (S "URL " ++ s) indent, cd)
    | .native "host:URLSearchParams" d =>
      if showHidden then unsup "inspect of URLSearchParams with showHidden"
      if hasKeys then unsup "inspect of URLSearchParams with own properties"
      if rt > depth then return (S "[Object]", cd)
      let mut out : Array Str := #[]
      for (n, x) in pairsOf d do
        out := out.push ((← formatPrimStr n 0) ++ S " => " ++ (← formatPrimStr x 0))
      let len : Int := out.foldl (fun acc s => acc + s.size + 2) (-2)
      let r := if len > 80 then S "URLSearchParams {\n  " ++ joinStrs out (S ",\n  ") ++ S " }"
        else if out.size > 0 then S "URLSearchParams { " ++ joinStrs out (S ", ") ++ S " }"
        else S "URLSearchParams {}"
      return (reindent r indent, cd)
    | .native "host:Buffer" #[.str s] =>
      if hasKeys then unsup "inspect of a Buffer with own properties"
      let n := s.size
      let shown := (s.extract 0 (min 50 n)).toList.map fun u => hex2 u.toNat
      let mut str := joinStrs shown.toArray #[32]
      if n > 50 then str := str ++ S s!" ... {n - 50} more byte{if n - 50 > 1 then "s" else ""}"
      return (S "<Buffer " ++ str ++ S ">", cd)
    | .native "host:Uint8Array" #[.str s] =>
      if hasKeys then unsup "inspect of a Uint8Array with own properties"
      if showHidden then unsup "inspect of a Uint8Array with showHidden"
      let open_ := S s!"Uint8Array({s.size}) ["
      if s.isEmpty then return (open_.push 93, cd)
      if rt > depth then return (S "[Uint8Array]", cd)
      if s.size > 100 then unsup "inspect of a typed array longer than maxArrayLength"
      let out := s.map fun u => S (toString u.toNat)
      let r ← reduceToSingle out #[] open_ (S "]") true (fun _ => true) indent (rt + 1) (rt + 1)
      return (r, rt + 1)
    | .native n _ =>
      if n.startsWith "host:" then unsup s!"inspect of a {(n.drop 5).toString} object"
      unsup "inspect of a function (function names are not modelled)"
    | .closure .. | .classCtor .. => unsup "inspect of a function (function names are not modelled)"
    | .cell => unsup "inspect of a cell"
    | kind =>
      -- showHidden adds own non-enumerable keys only; a plain object (a class instance included)
      -- with none prints as without it.
      if showHidden && (!o.hidden.isEmpty || !(kind matches .plain || (kind matches .array && o.proto.isNone))) then
        unsup "inspect with showHidden of an object with hidden properties or a built-in kind"
      let ctor ← ctorNameOf o true
      match kind with
      | .array =>
        if ctor != S "Array" then unsup "inspect of an array subclass instance"
        if hasHoles o then unsup "inspect of a sparse array"
        let xs := arrayElems o
        if xs.size != o.props.size || o.enumAccessors then unsup "inspect of an array with extra properties"
        for h : i in [0:o.props.size] do
          if o.props[i].1 != keyOfNat i then unsup "inspect of a sparse array"
        if xs.isEmpty && !showHidden then return (S "[]", cd)
        if rt > depth then return (S "[Array]", cd)
        if xs.size > 100 then unsup "inspect of an array longer than maxArrayLength"
        let rt := rt + 1
        let mut cd := rt
        let seen := seen.push a
        let mut output : Array Str := #[]
        for x in xs do
          let (s, cd') ← inspectVal x depth showHidden rt (indent + 2) cd seen
          cd := cd'
          output := output.push s
        if showHidden then output := output.push (S "[length]: " ++ formatNum xs.size.toFloat)
        let isNum := fun (i : Nat) => match xs[i]? with | some (.num _) => true | _ => false
        return (← reduceToSingle output #[] (S "[") (S "]") true isNum indent rt cd, cd)
      | .plain =>
        let ents ← enumEntries o
        let isObj := ctor == S "Object"
        let open_ := if isObj then S "{" else ctor ++ S " {"
        if ents.isEmpty then return (open_.push 125, cd)
        if rt > depth then return (if isObj then S "[Object]" else S "[" ++ ctor ++ S "]", cd)
        let (out, cd') ← fmtProps (ents.map fun (k, e) => (k, e, true)) depth showHidden (rt + 1) indent (rt + 1) (seen.push a)
        return (← reduceToSingle out #[] open_ (S "}") false (fun _ => false) indent (rt + 1) cd', cd')
      | .error _ =>
        if (ownData o "stack").isSome || (hiddenSlot o "stack").isSome then unsup "inspect of an error with its own stack"
        if (ownData o "errors").isSome then unsup "inspect of an AggregateError"
        let nameV ← chainData o "name"
        let msgV ← chainData o "message"
        let nm ← match nameV with
          | none | some .undef => pure (S "Error")
          | some (.str s) => pure s
          | some _ => unsup "inspect of an error whose name is not a string"
        -- `Error.prototype.toString`: the stack's first line
        let msg ← match msgV with
          | none | some .undef => pure #[]
          | some (.str s) => pure s
          | some _ => unsup "inspect of an error whose message is not a string"
        let toStr := if nm.isEmpty then msg else if msg.isEmpty then nm else nm ++ S ": " ++ msg
        let ents ← enumEntries o
        let mut keys : Array (Key × Ent × Bool) := #[]
        for (k, e) in ents do
          if k == S "message" || k == S "cause" then continue
          if k == S "name" && strIncludes toStr nm then continue
          keys := keys.push (k, e, true)
        if let some c := ownData o "cause" then keys := keys.push (S "cause", .val c, false)
        -- the stack has frames, so it is not wrapped in brackets
        let stack := improveStack (toStr.push 10 ++ opaqueFramesLine) ctor nm
        let base := reindent stack indent
        if keys.isEmpty then return (base, cd)
        if rt > depth then return (S "[" ++ ctor ++ S "]", cd)
        let (out, cd') ← fmtProps keys depth showHidden (rt + 1) indent (rt + 1) (seen.push a)
        return (← reduceToSingle out base (S "{") (S "}") false (fun _ => false) indent (rt + 1) cd', cd')
      | .map es =>
        if ctor != S "Map" then unsup "inspect of a Map subclass instance"
        let ents ← enumEntries o
        let open_ := S s!"Map({es.size}) " ++ S "{"
        if es.isEmpty && ents.isEmpty then return (open_.push 125, cd)
        if rt > depth then return (S "[Map]", cd)
        if es.size > 100 then unsup "inspect of a Map larger than maxArrayLength"
        let rt := rt + 1
        let mut cd := rt
        let seen := seen.push a
        let mut output : Array Str := #[]
        for (k, x) in es do
          let (ks, cd1) ← inspectVal k depth showHidden rt (indent + 2) cd seen
          let (xs, cd2) ← inspectVal x depth showHidden rt (indent + 2) cd1 seen
          cd := cd2
          output := output.push (ks ++ S " => " ++ xs)
        let (out, cd') ← fmtProps (ents.map fun (k, e) => (k, e, true)) depth showHidden rt indent cd seen
        return (← reduceToSingle (output ++ out) #[] open_ (S "}") false (fun _ => false) indent rt cd', cd')
      | .set es =>
        if ctor != S "Set" then unsup "inspect of a Set subclass instance"
        let ents ← enumEntries o
        let open_ := S s!"Set({es.size}) " ++ S "{"
        if es.isEmpty && ents.isEmpty then return (open_.push 125, cd)
        if rt > depth then return (S "[Set]", cd)
        if es.size > 100 then unsup "inspect of a Set larger than maxArrayLength"
        let rt := rt + 1
        let mut cd := rt
        let seen := seen.push a
        let mut output : Array Str := #[]
        for x in es do
          let (xs, cd1) ← inspectVal x depth showHidden rt (indent + 2) cd seen
          cd := cd1
          output := output.push xs
        let (out, cd') ← fmtProps (ents.map fun (k, e) => (k, e, true)) depth showHidden rt indent cd seen
        return (← reduceToSingle (output ++ out) #[] open_ (S "}") false (fun _ => false) indent rt cd', cd')
      | .regex src fl =>
        if ctor != S "RegExp" then unsup "inspect of a RegExp subclass instance"
        let base := S s!"/{src}/{fl}"
        let ents := (← enumEntries o).filter (·.1 != S "lastIndex")
        if ents.isEmpty || rt > depth then return (base, cd)
        let (out, cd') ← fmtProps (ents.map fun (k, e) => (k, e, true)) depth showHidden (rt + 1) indent (rt + 1) (seen.push a)
        return (← reduceToSingle out base (S "{") (S "}") false (fun _ => false) indent (rt + 1) cd', cd')
      | .promise st _ =>
        if ctor != S "Promise" then unsup "inspect of a Promise subclass instance"
        if rt > depth then return (S "[Promise]", cd)
        let rt := rt + 1
        let seen := seen.push a
        let (first, cd1) ← match st with
          | .pending => pure (S "<pending>", rt)
          | .fulfilled x => inspectVal x depth showHidden rt (indent + 2) rt seen
          | .rejected x => do
            let (s, c) ← inspectVal x depth showHidden rt (indent + 2) rt seen
            pure (S "<rejected> " ++ s, c)
        let ents ← enumEntries o
        let (out, cd') ← fmtProps (ents.map fun (k, e) => (k, e, true)) depth showHidden rt indent cd1 seen
        return (← reduceToSingle (#[first] ++ out) #[] (S "Promise {") (S "}") false (fun _ => false) indent rt cd', cd')
      | _ => unsup "inspect of this kind of object"

/-- `formatProperty` for each `(key, value or label, enumerable)`, at `recurseTimes` `rt`. -/
partial def fmtProps (ps : Array (Key × Ent × Bool)) (depth : Nat) (showHidden : Bool) (rt indent cd : Nat) (seen : Array Ref) : JS (Array Str × Nat) := do
  let mut cd := cd
  let mut out : Array Str := #[]
  for (k, e, en) in ps do
    let name := if en then keyName k else #[91] ++ keyName k ++ #[93]
    match e with
    | .val x =>
      let (s, cd') ← inspectVal x depth showHidden rt (indent + 2) cd seen
      cd := cd'
      out := out.push (name ++ S ": " ++ s)
    | .label l => out := out.push (name ++ S ": " ++ S l)
  return (out, cd)

end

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

/-- Whether `toString` is found as an own property of `o` or an object up its chain before the
built-in prototype. -/
partial def ownToStringUp (o : Obj) : JS Bool := do
  if o.props.any (·.1 == S "toString") || (hiddenSlot o "toString").isSome then return true
  match o.proto with
  | some p => ownToStringUp (← load p)
  | none => return false

/-- `%s` of an object: `String(v)` unless its `toString` is a built-in one (`hasBuiltInToString`),
then `inspect` at depth 0. `URL`, `URLSearchParams`, `Buffer` and typed arrays have their own. -/
def formatS (v : Val) : JS Str := do
  let .ref r := v | primStr v
  let o ← load r
  match o.kind with
  | .native "host:BigInt" #[.str d] => return d.push 110
  | .native "host:URL" d => match urlGet d "href" with
    | some g => match ← g with | .str s => return s | _ => unsup "%s of a URL"
    | none => unsup "%s of a URL"
  | .native "host:Buffer" #[.str s] => match utf8Decode (s.map (·.toNat.toUInt8)) with
    | some t => return t
    | none => unsup "%s of a Buffer that is not UTF-8"
  | .native "host:Uint8Array" #[.str s] => return joinStrs (s.map fun u => S (toString u.toNat)) #[44]
  | .native n _ => if n.startsWith "host:" then unsup s!"%s of a {(n.drop 5).toString} object" else unsup "%s of a function"
  | .closure .. | .classCtor .. => unsup "%s of a function"
  | _ =>
    if ← ownToStringUp o then unsup "%s of an object with its own toString"
    inspectWith v 0 false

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
              | .ref _ => do pure (some (← formatS t))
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
