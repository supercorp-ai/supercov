import PyLean.Proto
/-!
# `repr`, `str`, `format`, `str.format`, `%`-formatting, f-strings
-/
namespace PyLean

def exceptStr {α} : Except String α → HeapM α
  | .ok a => pure a
  | .error e => unsup e

def strOfResult (r : Val) (what : String) : HeapM String := do
  match r with
  | .str s => return s
  | _ => throwPy "TypeError" s!"{what} returned non-string (type {← typeName r})"

/-- `repr(v)`. Elements of containers go back through `d`. -/
def reprV (d : Dispatch) (v : Val) : PY String := do
  let sub := fun (x : Val) => do strOfResult (← d (.builtin "repr") #[x] #[]) "__repr__"
  match v with
  | .none => return "None"
  | .bool b => return if b then "True" else "False"
  | .int i => return toString i
  | .float f => exceptStr (floatRepr f)
  | .str s => exceptStr (strRepr s)
  | .bytes b => return bytesRepr b
  | .tuple xs =>
    if xs.size == 1 then return s!"({← sub xs[0]!},)"
    let mut parts := #[]
    for x in xs do parts := parts.push (← sub x)
    return "(" ++ ", ".intercalate parts.toList ++ ")"
  | .bi n =>
    if n == "NotImplemented" || n == "Ellipsis" then return n
    if isBiClass n then
      if n.contains '.' then unsup s!"repr of {n}"
      return s!"<class '{n}'>"
    unsup s!"repr of built-in {n}"
  | .ext n => unsup s!"repr of an import ({n})"
  | .unbound => unsup "repr of an unbound local"
  | .ref a =>
    match ← load a with
    | .list xs =>
      let mut parts := #[]
      for x in xs do parts := parts.push (← sub x)
      return "[" ++ ", ".intercalate parts.toList ++ "]"
    | .dict es _ =>
      let mut parts := #[]
      for (k, x) in es do parts := parts.push s!"{← sub k}: {← sub x}"
      return "{" ++ ", ".intercalate parts.toList ++ "}"
    | .set es _ fr =>
      if es.size > 1 then unsup "repr of a set (hash order)"
      let inner ← if es.isEmpty then pure "" else sub es[0]!
      if fr then return if es.isEmpty then "frozenset()" else s!"frozenset(\{{inner}})"
      return if es.isEmpty then "set()" else "{" ++ inner ++ "}"
    | .bytearray b => return s!"bytearray({bytesRepr b})"
    | .range s e st => return if st == 1 then s!"range({s}, {e})" else s!"range({s}, {e}, {st})"
    | .slice lo hi st => return s!"slice({← sub lo}, {← sub hi}, {← sub st})"
    | .cls ci =>
      match ← lookupMro (← mroOf ci.metacls) "__repr__" with
      | some (f, owner@(.ref _)) => strOfResult (← callV d (← bindFound d f v owner) #[]) "__repr__"
      | _ => return s!"<class '{if ci.module == "builtins" then "" else ci.module ++ "."}{ci.qualname}'>"
    | .inst c _ =>
      match ← lookupMro (← mroOf c) "__repr__" with
      | some (.bi "object.__repr__", _) => unsup "default repr (shows an address)"
      | some (.bi "BaseException.__repr__", _) => excRepr v
      | some (f, owner) => strOfResult (← callV d (← bindFound d f v owner) #[]) "__repr__"
      | none => unsup "repr"
    | _ => unsup "repr of a built-in object (shows an address)"
where
  excRepr (v : Val) : PY String := do
    let name ← typeName v
    let args ← getAttr d v "args"
    match args with
    | .tuple #[x] => return s!"{name}({← strOfResult (← d (.builtin "repr") #[x] #[]) "__repr__"})"
    | a => return name ++ (← strOfResult (← d (.builtin "repr") #[a] #[]) "__repr__")

/-- `BaseException.__str__`. -/
def excStr (d : Dispatch) (v : Val) : PY String := do
  match ← getAttr d v "args" with
  | .tuple #[] => return ""
  | .tuple #[x] => strOfResult (← d (.builtin "str") #[x] #[]) "__str__"
  | a => reprV d a

/-- `str(v)`. -/
def strV (d : Dispatch) (v : Val) : PY String := do
  match v with
  | .str s => return s
  | .ref a =>
    match ← load a with
    | .inst c _ =>
      match ← lookupMro (← mroOf c) "__str__" with
      | some (.bi "object.__str__", _) => reprV d v
      | some (.bi "BaseException.__str__", _) => excStr d v
      | some (.bi "KeyError.__str__", _) =>
        match ← getAttr d v "args" with
        | .tuple #[x] => reprV d x
        | _ => excStr d v
      | some (f, owner) => strOfResult (← callV d (← bindFound d f v owner) #[]) "__str__"
      | none => reprV d v
    | _ => reprV d v
  | _ => reprV d v

/-! ## Format specifications -/

structure Spec where
  fill : Char := ' '
  align : Option Char := none
  sign : Char := '-'
  alt : Bool := false
  zero : Bool := false
  width : Nat := 0
  prec : Option Nat := none
  ty : Option Char := none

def parseSpec (s : String) : Except String Spec := Id.run do
  let cs := s.toList.toArray
  let mut i := 0
  let mut sp : Spec := {}
  let isAlign := fun (c : Char) => c == '<' || c == '>' || c == '^' || c == '='
  if cs.size ≥ 2 && isAlign cs[1]! then
    sp := { sp with fill := cs[0]!, align := some cs[1]! }; i := 2
  else if cs.size ≥ 1 && isAlign cs[0]! then
    sp := { sp with align := some cs[0]! }; i := 1
  if i < cs.size && (cs[i]! == '+' || cs[i]! == '-' || cs[i]! == ' ') then
    sp := { sp with sign := cs[i]! }; i := i + 1
  if i < cs.size && cs[i]! == '#' then sp := { sp with alt := true }; i := i + 1
  if i < cs.size && cs[i]! == '0' then sp := { sp with zero := true }; i := i + 1
  let mut w := 0
  while i < cs.size && cs[i]!.isDigit do w := w * 10 + (cs[i]!.toNat - 48); i := i + 1
  sp := { sp with width := w }
  if i < cs.size && (cs[i]! == ',' || cs[i]! == '_') then return .error "grouping in a format spec"
  if i < cs.size && cs[i]! == '.' then
    i := i + 1
    let mut p := 0
    while i < cs.size && cs[i]!.isDigit do p := p * 10 + (cs[i]!.toNat - 48); i := i + 1
    sp := { sp with prec := some p }
  if i < cs.size then sp := { sp with ty := some cs[i]! }; i := i + 1
  if i < cs.size then return .error "a format spec with trailing characters"
  return .ok sp

def pad (s : String) (sp : Spec) (dfltAlign : Char) (signLen : Nat := 0) : String :=
  let n := s.length
  if n ≥ sp.width then s else
  let k := sp.width - n
  let fillS := fun (m : Nat) => String.ofList (List.replicate m sp.fill)
  match sp.align.getD dfltAlign with
  | '<' => s ++ fillS k
  | '^' => fillS (k / 2) ++ s ++ fillS (k - k / 2)
  | '=' => (s.take signLen).toString ++ fillS k ++ (s.drop signLen).toString
  | _ => fillS k ++ s

def fmtInt (i : Int) (sp : Spec) : Except String String := do
  let (body, pre) ← match sp.ty.getD 'd' with
    | 'd' | 'n' => pure (toString i.natAbs, "")
    | 'x' => pure (natToHex i.natAbs, if sp.alt then "0x" else "")
    | 'X' => pure ((natToHex i.natAbs).toUpper, if sp.alt then "0X" else "")
    | 'o' => pure (String.ofList (Nat.toDigits 8 i.natAbs), if sp.alt then "0o" else "")
    | 'b' => pure (String.ofList (Nat.toDigits 2 i.natAbs), if sp.alt then "0b" else "")
    | c => throw s!"format type {c} for an int"
  if sp.prec.isSome then throw "precision for an int"
  let sign := if i < 0 then "-" else if sp.sign == '+' then "+" else if sp.sign == ' ' then " " else ""
  let s := sign ++ pre ++ body
  if sp.zero && sp.align.isNone then
    return pad s { sp with fill := '0', align := some '=' } '>' (sign.length + pre.length)
  return pad s sp '>' (sign.length + pre.length)

/-- `format(v, spec)`. -/
def formatV (d : Dispatch) (v : Val) (spec : String) : PY String := do
  if let .ref a := v then
    if let .inst c _ ← load a then
      match ← lookupMro (← mroOf c) "__format__" with
      | some (.bi _, _) | none =>
        if spec.isEmpty then return ← strV d v
        throwPy "TypeError" s!"unsupported format string passed to {← className c}.__format__"
      | some (f, owner) => return ← strOfResult (← callV d (← bindFound d f v owner) #[.str spec]) "__format__"
  if spec.isEmpty then return ← strV d v
  let sp ← exceptStr (parseSpec spec)
  match v with
  | .int _ | .bool _ => exceptStr (fmtInt (asInt? v).get! sp)
  | .str s =>
    if !(sp.ty.isNone || sp.ty == some 's') then unsup "format type for a str"
    if sp.zero || sp.sign != '-' || sp.alt then unsup "format flags for a str"
    let s := match sp.prec with | some p => (s.take p).toString | none => s
    return pad s sp '<'
  | _ => unsup s!"format spec {spec} for a {← typeName v}"

/-- One f-string field: conversion (`'s'`, `'r'`, `'a'` or none), then `format`. -/
def fmtField (d : Dispatch) (v : Val) (conv : Option Char) (spec : String) : PY String := do
  match conv with
  | none => formatV d v spec
  | some 's' => formatV d (.str (← strV d v)) spec
  | some 'r' => formatV d (.str (← reprV d v)) spec
  | some _ => unsup "ascii() conversion"

/-- `template.format(*args, **kw)`. -/
def strFormat (d : Dispatch) (tmpl : String) (args : Array Val) (kw : Array (String × Val)) : PY String := do
  let cs := tmpl.toList.toArray
  let mut out := ""
  let mut i := 0
  let mut auto : Option Nat := none   -- next automatic index; `none` until a field is seen
  let mut manual := false
  for _ in [0:cs.size + 1] do
    if i ≥ cs.size then break
    let c := cs[i]!
    if c == '{' then
      if i + 1 < cs.size && cs[i+1]! == '{' then out := out.push '{'; i := i + 2; continue
      -- a field up to the matching '}'
      let mut j := i + 1
      let mut depth := 1
      while j < cs.size && depth > 0 do
        if cs[j]! == '{' then depth := depth + 1
        else if cs[j]! == '}' then depth := depth - 1
        if depth > 0 then j := j + 1
      if j ≥ cs.size then throwPy "ValueError" "expected '}' before end of string"
      let field := String.ofList (cs.extract (i + 1) j).toList
      if field.contains '{' then unsup "nested replacement fields in a format spec"
      let (head, spec) := match field.splitOn ":" with
        | h :: rest => (h, ":".intercalate rest)
        | [] => ("", "")
      let (name, conv) : String × Option Char := match head.splitOn "!" with
        | [n] => (n, none)
        | [n, c] => (n, c.toList.head?)
        | _ => (head, some '?')
      if conv == some '?' then throwPy "ValueError" "expected ':' after conversion specifier"
      if name.contains '.' || name.contains '[' then unsup "attribute or index in a format field"
      let v ← if name.isEmpty then do
          if manual then throwPy "ValueError" "cannot switch from manual field specification to automatic field numbering"
          let n := auto.getD 0
          auto := some (n + 1)
          match args[n]? with
          | some v => pure v
          | none => throwPy "IndexError" s!"Replacement index {n} out of range for positional args tuple"
        else if name.all Char.isDigit then do
          if auto.isSome then throwPy "ValueError" "cannot switch from automatic field numbering to manual field specification"
          manual := true
          let n := name.toNat!
          match args[n]? with
          | some v => pure v
          | none => throwPy "IndexError" s!"Replacement index {n} out of range for positional args tuple"
        else match lookupStr kw name with
          | some v => pure v
          | none => throw (.raise (← newExc "KeyError" #[.str name]))
      out := out ++ (← fmtField d v conv spec)
      i := j + 1
    else if c == '}' then
      if i + 1 < cs.size && cs[i+1]! == '}' then out := out.push '}'; i := i + 2; continue
      throwPy "ValueError" "Single '}' encountered in format string"
    else out := out.push c; i := i + 1
  return out

/-! ## `%`-formatting (`str % args` and `bytes % args`) -/

/-- `tmpl % arg` over code points; `isBytes` for the `bytes` flavour (code points are bytes). -/
def percentFormat (d : Dispatch) (isBytes : Bool) (tmpl : Array Nat) (arg : Val) : PY (Array Nat) := do
  let isMapping ← match arg with
    | .ref a => do pure ((← load a) matches .dict ..)
    | _ => pure false
  let args : Array Val := match arg with
    | .tuple xs => xs
    | v => #[v]
  let fromStr := fun (s : String) => s.toList.toArray.map (·.toNat)
  let mut out : Array Nat := #[]
  let mut i := 0
  let mut ai := 0
  let mut usedMap := false
  for _ in [0:tmpl.size + 1] do
    if i ≥ tmpl.size then break
    let c := tmpl[i]!
    if c != 37 then out := out.push c; i := i + 1; continue
    let start := i
    i := i + 1
    if i ≥ tmpl.size then throwPy "ValueError" "incomplete format"
    -- mapping key
    let mut keyVal : Option Val := none
    if tmpl[i]! == 40 then
      let mut j := i + 1
      let mut depth := 1
      while j < tmpl.size && depth > 0 do
        if tmpl[j]! == 40 then depth := depth + 1
        if tmpl[j]! == 41 then depth := depth - 1
        if depth > 0 then j := j + 1
      if j ≥ tmpl.size then throwPy "ValueError" "incomplete format key"
      if !isMapping then throwPy "TypeError" "format requires a mapping"
      let keyChars := tmpl.extract (i + 1) j
      let key : Val := if isBytes then .bytes (keyChars.map (·.toUInt8)) else .str (String.ofList (keyChars.toList.map Char.ofNat))
      keyVal := some (← getItem d arg key)
      usedMap := true
      i := j + 1
    -- flags
    let mut left := false
    let mut zero := false
    let mut plus := false
    let mut space := false
    let mut alt := false
    while i < tmpl.size && [45, 48, 43, 32, 35].contains tmpl[i]! do
      match tmpl[i]! with
      | 45 => left := true | 48 => zero := true | 43 => plus := true | 32 => space := true
      | _ => alt := true
      i := i + 1
    let mut width := 0
    if i < tmpl.size && tmpl[i]! == 42 then unsup "* width in %-format"
    while i < tmpl.size && isDigitB tmpl[i]! do width := width * 10 + (tmpl[i]! - 48); i := i + 1
    if i < tmpl.size && tmpl[i]! == 46 then unsup "precision in %-format"
    if i ≥ tmpl.size then throwPy "ValueError" "incomplete format"
    let conv := tmpl[i]!
    i := i + 1
    if conv == 37 then out := out.push 37; continue
    let v ← match keyVal with
      | some v => pure v
      | none =>
        match args[ai]? with
        | some v => ai := ai + 1; pure v
        | none => throwPy "TypeError" "not enough arguments for format string"
    let numeric := fun (v : Val) (convName : String) => do
      match asInt? v with
      | some n => pure n
      | none => match v with
        | .float _ => unsup "%-format of a float"
        | _ => throwPy "TypeError" s!"%{convName} format: {if convName == "d" || convName == "i" || convName == "u" then "a real number" else "an integer"} is required, not {← typeName v}"
    let (body, signStr, pre) : Array Nat × String × String ← match Char.ofNat conv with
      | 's' | 'b' =>
        if isBytes then
          match ← bytesOf? v with
          | some b => pure (b.map (·.toNat), "", "")
          | none =>
            match ← callSpecial d v "__bytes__" #[] with
            | some (.bytes b) => pure (b.map (·.toNat), "", "")
            | some _ => unsup "__bytes__ returning a non-bytes"
            | none => throwPy "TypeError" s!"%b requires a bytes-like object, or an object that implements __bytes__, not '{← typeName v}'"
        else if conv == 98 then throwPy "ValueError" s!"unsupported format character 'b' (0x62) at index {start + 1}"
        else pure (fromStr (← strV d v), "", "")
      | 'r' | 'a' =>
        let r ← reprV d v
        if isBytes && !asciiOnly r then unsup "ascii() of a non-ASCII repr"
        if conv == 97 && !isBytes then unsup "%a"
        pure (fromStr r, "", "")
      | 'd' | 'i' | 'u' =>
        let n ← numeric v (String.singleton (Char.ofNat conv))
        pure (fromStr (toString n.natAbs), if n < 0 then "-" else if plus then "+" else if space then " " else "", "")
      | 'x' | 'X' | 'o' =>
        let n ← numeric v (String.singleton (Char.ofNat conv))
        let digits := match conv with
          | 120 => natToHex n.natAbs | 88 => (natToHex n.natAbs).toUpper
          | _ => String.ofList (Nat.toDigits 8 n.natAbs)
        let pre := if alt then (match conv with | 120 => "0x" | 88 => "0X" | _ => "0o") else ""
        pure (fromStr digits, if n < 0 then "-" else if plus then "+" else if space then " " else "", pre)
      | 'c' =>
        match asInt? v with
        | some n =>
          if isBytes then
            if n < 0 || n > 255 then throwPy "OverflowError" "%c arg not in range(256)"
            pure (#[n.toNat], "", "")
          else
            if n < 0 || n > 0x10ffff then throwPy "OverflowError" "%c arg not in range(0x110000)"
            pure (#[n.toNat], "", "")
        | none =>
          match v with
          | .str s => if s.length == 1 && !isBytes then pure (fromStr s, "", "") else throwPy "TypeError" "%c requires int or char"
          | _ => match ← bytesOf? v with
            | some b => if b.size == 1 && isBytes then pure (#[b[0]!.toNat], "", "") else throwPy "TypeError" "%c requires an integer in range(256) or a single byte"
            | none => throwPy "TypeError" (if isBytes then "%c requires an integer in range(256) or a single byte" else "%c requires int or char")
      | ch =>
        throwPy "ValueError" s!"unsupported format character '{ch}' ({"0x" ++ natToHex conv}) at index {i - 1}"
    let pfx := fromStr (signStr ++ pre)
    let len := pfx.size + body.size
    if width > len then
      let k := width - len
      if left then out := out ++ pfx ++ body ++ Array.replicate k 32
      else if zero && [100, 105, 117, 120, 88, 111].contains conv then out := out ++ pfx ++ Array.replicate k 48 ++ body
      else out := out ++ Array.replicate k 32 ++ pfx ++ body
    else out := out ++ pfx ++ body
  if ai < args.size && !isMapping then
    throwPy "TypeError" (if isBytes then "not all arguments converted during bytes formatting" else "not all arguments converted during string formatting")
  let _ := usedMap
  return out

end PyLean
