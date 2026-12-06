import JsLean.Node.Num
/-!
# Text: UTF-8, Node's byte encodings, URI coding, `JSON.parse`

Bytes are `Array UInt8`. UTF-8 decoding replaces ill-formed sequences per the WHATWG Encoding
Standard (maximal subparts), as V8 and Node do; encoding turns lone surrogates into U+FFFD.
-/
namespace JsLean.Node

abbrev Bytes := Array UInt8

/-- Code points of a JS string; lone surrogates stay as they are. -/
def codePoints (s : Str) : Array Nat := Id.run do
  let mut out : Array Nat := #[]
  let mut i := 0
  for _ in [0:s.size] do
    if i ≥ s.size then break
    let c := s[i]!.toNat
    if 0xD800 ≤ c && c < 0xDC00 && i + 1 < s.size then
      let d := s[i+1]!.toNat
      if 0xDC00 ≤ d && d < 0xE000 then
        out := out.push (0x10000 + (c - 0xD800) * 1024 + (d - 0xDC00)); i := i + 2; continue
    out := out.push c; i := i + 1
  return out

def isSurrogate (c : Nat) : Bool := 0xD800 ≤ c && c < 0xE000

def pushCp (s : Str) (c : Nat) : Str :=
  if c < 0x10000 then s.push c.toUInt16
  else let m := c - 0x10000; (s.push (0xD800 + m / 1024).toUInt16).push (0xDC00 + m % 1024).toUInt16

def utf8Of (c : Nat) : Bytes :=
  let c := if isSurrogate c then 0xFFFD else c
  if c < 0x80 then #[c.toUInt8]
  else if c < 0x800 then #[(0xC0 + c / 64).toUInt8, (0x80 + c % 64).toUInt8]
  else if c < 0x10000 then #[(0xE0 + c / 4096).toUInt8, (0x80 + c / 64 % 64).toUInt8, (0x80 + c % 64).toUInt8]
  else #[(0xF0 + c / 262144).toUInt8, (0x80 + c / 4096 % 64).toUInt8, (0x80 + c / 64 % 64).toUInt8, (0x80 + c % 64).toUInt8]

def utf8Encode (s : Str) : Bytes := (codePoints s).foldl (fun acc c => acc ++ utf8Of c) #[]

/-- WHATWG UTF-8 decode; `none` on the first error when `fatal`. -/
def utf8Decode (b : Bytes) (fatal : Bool := false) : Option Str := Id.run do
  let mut out : Str := #[]
  let mut needed := 0
  let mut seen := 0
  let mut cp := 0
  let mut lower := 0x80
  let mut upper := 0xBF
  let mut i := 0
  for _ in [0:2 * b.size + 1] do
    if i ≥ b.size then break
    let x := b[i]!.toNat
    if needed == 0 then
      i := i + 1
      if x < 0x80 then out := out.push x.toUInt16
      else if 0xC2 ≤ x && x ≤ 0xDF then needed := 1; cp := x % 32
      else if 0xE0 ≤ x && x ≤ 0xEF then
        if x == 0xE0 then lower := 0xA0
        if x == 0xED then upper := 0x9F
        needed := 2; cp := x % 16
      else if 0xF0 ≤ x && x ≤ 0xF4 then
        if x == 0xF0 then lower := 0x90
        if x == 0xF4 then upper := 0x8F
        needed := 3; cp := x % 8
      else
        if fatal then return none
        out := out.push 0xFFFD
      continue
    if x < lower || x > upper then
      needed := 0; seen := 0; cp := 0; lower := 0x80; upper := 0xBF
      if fatal then return none
      out := out.push 0xFFFD
      continue  -- the byte is processed again
    i := i + 1
    lower := 0x80; upper := 0xBF
    cp := cp * 64 + x % 64
    seen := seen + 1
    if seen == needed then
      out := pushCp out cp
      needed := 0; seen := 0; cp := 0
  if needed != 0 then
    if fatal then return none
    out := out.push 0xFFFD
  return some out

def latin1Encode (s : Str) : Bytes := s.map (fun u => (u.toNat % 256).toUInt8)
def latin1Decode (b : Bytes) : Str := b.map (·.toUInt16)
def asciiDecode (b : Bytes) : Str := b.map (fun x => (x.toNat % 128).toUInt16)

def utf16leEncode (s : Str) : Bytes :=
  s.foldl (fun acc u => (acc.push (u.toNat % 256).toUInt8).push (u.toNat / 256).toUInt8) #[]

def utf16leDecode (b : Bytes) : Str := Id.run do
  let mut out : Str := #[]
  for k in [0:b.size / 2] do out := out.push (b[2*k]!.toNat + 256 * b[2*k+1]!.toNat).toUInt16
  return out

def b64Chars : String := "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
def b64UrlChars : String := "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"

def base64Encode (b : Bytes) (url : Bool) : Str := Id.run do
  let tbl := (if url then b64UrlChars else b64Chars).toList.toArray
  let mut out : Str := #[]
  let mut i := 0
  for _ in [0:b.size / 3 + 1] do
    if i ≥ b.size then break
    let n := b.size - i
    let x0 := b[i]!.toNat
    let x1 := if n > 1 then b[i+1]!.toNat else 0
    let x2 := if n > 2 then b[i+2]!.toNat else 0
    let v := x0 * 65536 + x1 * 256 + x2
    let cs := [v / 262144, v / 4096 % 64, v / 64 % 64, v % 64]
    let k := if n ≥ 3 then 4 else n + 1
    for j in [0:4] do
      if j < k then out := out.push (tbl[cs[j]!]!).toNat.toUInt16
      else if !url then out := out.push 61
    i := i + 3
  return out

def b64Val (c : Nat) : Option Nat :=
  if 65 ≤ c && c ≤ 90 then some (c - 65)
  else if 97 ≤ c && c ≤ 122 then some (c - 71)
  else if 48 ≤ c && c ≤ 57 then some (c + 4)
  else if c == 43 || c == 45 then some 62
  else if c == 47 || c == 95 then some 63
  else none

/-- Node's lenient base64 (and base64url) decoding: both alphabets, other characters skipped,
stop at the first `=`. -/
def base64Decode (s : Str) : Bytes := Id.run do
  let mut vals : Array Nat := #[]
  for u in s do
    -- Node looks up the low byte of each code unit (U+D83D reads as `=`)
    let c := u.toNat % 256
    if c == 61 then break
    if let some v := b64Val c then vals := vals.push v
  let mut out : Bytes := #[]
  let mut i := 0
  for _ in [0:vals.size / 4 + 1] do
    let n := vals.size - i
    if n < 2 then break
    let g := fun (k : Nat) => if k < n then vals[i + k]! else 0
    let v := g 0 * 262144 + g 1 * 4096 + g 2 * 64 + g 3
    out := out.push (v / 65536).toUInt8
    if n ≥ 3 then out := out.push (v / 256 % 256).toUInt8
    if n ≥ 4 then out := out.push (v % 256).toUInt8
    i := i + 4
  return out

def hexVal? (c : Nat) : Option Nat :=
  if 48 ≤ c && c ≤ 57 then some (c - 48)
  else if 97 ≤ c && c ≤ 102 then some (c - 87)
  else if 65 ≤ c && c ≤ 70 then some (c - 55)
  else none

/-- Node's hex decoding: pairs until the first invalid one (low byte of each code unit). -/
def hexDecode (s : Str) : Bytes := Id.run do
  let mut out : Bytes := #[]
  for k in [0:s.size / 2] do
    match hexVal? (s[2*k]!.toNat % 256), hexVal? (s[2*k+1]!.toNat % 256) with
    | some a, some b => out := out.push (a * 16 + b).toUInt8
    | _, _ => break
  return out

def hexEncode (b : Bytes) : Str :=
  b.foldl (fun acc x => (acc.push (hexDigit (x.toNat / 16))).push (hexDigit (x.toNat % 16))) #[]

/-- Node encoding names, normalised; `none` for unknown ones. -/
def normEncoding (e : String) : Option String :=
  match e.toLower with
  | "utf8" | "utf-8" => some "utf8"
  | "latin1" | "binary" => some "latin1"
  | "ascii" => some "ascii"
  | "base64" => some "base64"
  | "base64url" => some "base64url"
  | "hex" => some "hex"
  | "ucs2" | "ucs-2" | "utf16le" | "utf-16le" => some "utf16le"
  | _ => none

def encodeStr (s : Str) (enc : String) : Bytes :=
  match enc with
  | "latin1" | "ascii" => latin1Encode s
  | "base64" | "base64url" => base64Decode s
  | "hex" => hexDecode s
  | "utf16le" => utf16leEncode s
  | _ => utf8Encode s

def decodeBytes (b : Bytes) (enc : String) : Str :=
  match enc with
  | "latin1" => latin1Decode b
  | "ascii" => asciiDecode b
  | "base64" => base64Encode b false
  | "base64url" => base64Encode b true
  | "hex" => hexEncode b
  | "utf16le" => utf16leDecode b
  | _ => (utf8Decode b).getD #[]

/-! ## URI coding (ECMA-262 19.2.6) -/

def uriError {α} : JS α := do throwVal (← newError "URIError" (.str (Str.ofString "URI malformed")))

def uriUnreserved (c : Nat) : Bool :=
  isAsciiAlnum c || "-_.!~*'()".toList.any (·.toNat == c)
where isAsciiAlnum (c : Nat) := (48 ≤ c && c ≤ 57) || (65 ≤ c && c ≤ 90) || (97 ≤ c && c ≤ 122)

def uriReserved : String := ";/?:@&=+$,"

def hexUpper (n : Nat) : UInt16 := (if n < 10 then 48 + n else 55 + n).toUInt16

def uriEncode (s : Str) (extra : String) : JS Str := do
  let mut out : Str := #[]
  for c in codePoints s do
    if uriUnreserved c || extra.toList.any (·.toNat == c) then out := out.push c.toUInt16
    else
      if isSurrogate c then uriError
      for b in utf8Of c do out := (out.push 37 |>.push (hexUpper (b.toNat / 16))).push (hexUpper (b.toNat % 16))
  return out

def uriDecode (s : Str) (preserve : String) : JS Str := do
  let mut out : Str := #[]
  let mut k := 0
  let byteAt := fun (j : Nat) => do
    if j + 2 ≥ s.size then uriError
    if s[j]!.toNat != 37 then uriError
    match hexVal? s[j+1]!.toNat, hexVal? s[j+2]!.toNat with
    | some a, some b => pure (a * 16 + b)
    | _, _ => uriError
  for _ in [0:s.size + 1] do
    if k ≥ s.size then break
    let c := s[k]!.toNat
    if c != 37 then out := out.push c.toUInt16; k := k + 1; continue
    if k + 2 ≥ s.size then uriError
    let b ← byteAt k
    if b < 0x80 then
      if preserve.toList.any (·.toNat == b) then out := out ++ s.extract k (k + 3)
      else out := out.push b.toUInt16
      k := k + 3
      continue
    let n := if b / 32 == 6 then 2 else if b / 16 == 14 then 3 else if b / 8 == 30 then 4 else 0
    if n == 0 then uriError
    if k + 3 * n > s.size then uriError
    let mut bytes : Bytes := #[b.toUInt8]
    for j in [1:n] do
      let x ← byteAt (k + 3 * j)
      if x / 64 != 2 then uriError
      bytes := bytes.push x.toUInt8
    match utf8Decode bytes true with
    | some t => if t.isEmpty then uriError else out := out ++ t
    | none => uriError
    k := k + 3 * n
  return out

/-! ## JSON.parse (ECMA-404 grammar; no reviver) -/

def jsonError {α} (msg : String) : JS α := do
  throwVal (← newError "SyntaxError" (.str (Str.ofString msg)))

/-- An array index key (`0` … `2^32 - 2`, canonical): its value. -/
def arrayIndexKey (k : Key) : Option Nat :=
  if k.isEmpty || k.size > 10 || !k.all (fun u => 48 ≤ u.toNat && u.toNat ≤ 57) then none
  else if k.size > 1 && k[0]!.toNat == 48 then none
  else
    let v := k.foldl (fun a u => a * 10 + (u.toNat - 48)) 0
    if v < 4294967295 then some v else none

/-- Own property order of an ordinary object: array indices ascending, then strings in creation
order. Duplicates keep the first position and the last value. -/
def orderProps (ps : Array (Key × Val)) : Array (Key × Val) := Id.run do
  let mut out : Array (Key × Val) := #[]
  for (k, v) in ps do
    match out.findIdx? (·.1 == k) with
    | some i => out := out.set! i (k, v)
    | none => out := out.push (k, v)
  let idx := (out.filter fun (k, _) => (arrayIndexKey k).isSome).qsort fun a b =>
    (arrayIndexKey a.1).getD 0 < (arrayIndexKey b.1).getD 0
  return idx ++ out.filter fun (k, _) => (arrayIndexKey k).isNone

structure JP where
  s : Array Nat
  pos : Nat

def jsonWs (c : Nat) : Bool := c == 9 || c == 10 || c == 13 || c == 32

def jsonParseText (text : Str) : JS Val := do
  let s := strCodes text
  let skip := fun (i : Nat) => Id.run do
    let mut j := i
    for _ in [0:s.size + 1] do
      if h : j < s.size then
        if jsonWs s[j] then j := j + 1 else break
      else break
    return j
  let parseString := fun (i : Nat) => show JS (Str × Nat) from do
    -- s[i] = '"'
    let mut out : Str := #[]
    let mut j := i + 1
    for _ in [0:s.size + 1] do
      if j ≥ s.size then jsonError "Unterminated string in JSON"
      let c := s[j]!
      if c == 34 then return (out, j + 1)
      if c < 0x20 then jsonError "Bad control character in string literal in JSON"
      if c != 92 then out := out.push c.toUInt16; j := j + 1; continue
      let some e := s[j+1]? | jsonError "Bad escaped character in JSON"
      match e with
      | 34 | 92 | 47 => out := out.push e.toUInt16; j := j + 2
      | 98 => out := out.push 8; j := j + 2
      | 102 => out := out.push 12; j := j + 2
      | 110 => out := out.push 10; j := j + 2
      | 114 => out := out.push 13; j := j + 2
      | 116 => out := out.push 9; j := j + 2
      | 117 =>
        let mut v := 0
        for t in [0:4] do
          match (s[j + 2 + t]?).bind hexVal? with
          | some d => v := v * 16 + d
          | none => jsonError "Bad Unicode escape in JSON"
        out := out.push v.toUInt16; j := j + 6
      | _ => jsonError "Bad escaped character in JSON"
    jsonError "Unterminated string in JSON"
  let parseNumber := fun (i : Nat) => show JS (Float × Nat) from do
    let mut j := i
    let neg := s[j]? == some 45
    if neg then j := j + 1
    let digitsFrom := fun (k : Nat) => Id.run do
      let mut m := k
      for _ in [0:s.size + 1] do
        if h : m < s.size then
          if isDecDigit s[m] then m := m + 1 else break
        else break
      return m
    if s[j]? == some 48 then j := j + 1
    else
      let e := digitsFrom j
      if e == j then jsonError "No number after minus sign in JSON"
      j := e
    let intEnd := j
    let mut fracDigits : Array Nat := #[]
    if s[j]? == some 46 then
      let e := digitsFrom (j + 1)
      if e == j + 1 then jsonError "Unterminated fractional number in JSON"
      fracDigits := s.extract (j + 1) e
      j := e
    let mut exp : Int := 0
    if s[j]? == some 101 || s[j]? == some 69 then
      let mut k := j + 1
      let mut eneg := false
      if s[k]? == some 43 then k := k + 1
      else if s[k]? == some 45 then eneg := true; k := k + 1
      let e := digitsFrom k
      if e == k then jsonError "Exponent part is missing a number in JSON"
      let ev : Nat := (s.extract k e).foldl (fun a d => min (a * 10 + (d - 48)) 100000000) 0
      exp := if eneg then -(ev : Int) else (ev : Int)
      j := e
    let intDigits := s.extract (if neg then i + 1 else i) intEnd
    let mant := (intDigits ++ fracDigits).foldl (fun a d => a * 10 + (d - 48)) 0
    let v := decToFloat mant (exp - fracDigits.size)
    return (if neg then -v else v, j)
  -- iterative parser with an explicit stack of open containers
  let mut stack : Array (Bool × Array (Key × Val) × Option Key) := #[]  -- (isArray, items, pending key)
  let mut i := skip 0
  let mut result : Option Val := none
  for _ in [0:4 * s.size + 4] do
    -- parse a value at i
    let some c := s[i]? | jsonError "Unexpected end of JSON input"
    let mut v : Option Val := none
    if c == 123 then
      let j := skip (i + 1)
      if s[j]? == some 125 then v := some (.ref (← alloc { kind := .plain, props := #[] })); i := j + 1
      else
        if s[j]? != some 34 then jsonError "Expected property name in JSON"
        let (k, j2) ← parseString j
        let j3 := skip j2
        if s[j3]? != some 58 then jsonError "Expected ':' after property name in JSON"
        stack := stack.push (false, #[], some k)
        i := skip (j3 + 1)
        continue
    else if c == 91 then
      let j := skip (i + 1)
      if s[j]? == some 93 then v := some (← newArray #[]); i := j + 1
      else stack := stack.push (true, #[], none); i := j; continue
    else if c == 34 then
      let (str, j) ← parseString i
      v := some (.str str); i := j
    else if c == 45 || isDecDigit c then
      let (f, j) ← parseNumber i
      v := some (.num f); i := j
    else
      let lit := fun (w : String) => (s.extract i (i + w.length)).toList == w.toList.map (·.toNat)
      if lit "true" then v := some (.bool true); i := i + 4
      else if lit "false" then v := some (.bool false); i := i + 5
      else if lit "null" then v := some .null; i := i + 4
      else jsonError "Unexpected token in JSON"
    -- reduce: attach the value to open containers, closing them as far as possible
    let mut cur := v.get!
    let mut done := false
    for _ in [0:stack.size + 1] do
      i := skip i
      match stack.back? with
      | none => result := some cur; done := true; break
      | some (isArr, items, key) =>
        let items := items.push (key.getD #[], cur)
        stack := stack.pop
        match s[i]? with
        | some 44 =>
          i := skip (i + 1)
          if isArr then stack := stack.push (true, items, none); break
          if s[i]? != some 34 then jsonError "Expected double-quoted property name in JSON"
          let (k, j2) ← parseString i
          let j3 := skip j2
          if s[j3]? != some 58 then jsonError "Expected ':' after property name in JSON"
          stack := stack.push (false, items, some k)
          i := skip (j3 + 1)
          break
        | some 93 =>
          if !isArr then jsonError "Expected ',' or '}' after property value in JSON"
          cur ← newArray (items.map (·.2)); i := i + 1
        | some 125 =>
          if isArr then jsonError "Expected ',' or ']' after array element in JSON"
          cur := .ref (← alloc { kind := .plain, props := orderProps items }); i := i + 1
        | _ => jsonError (if isArr then "Expected ',' or ']' after array element in JSON" else "Expected ',' or '}' after property value in JSON")
    if done then break
  match result with
  | none => jsonError "Unexpected end of JSON input"
  | some r =>
    if skip i < s.size then jsonError "Unexpected non-whitespace character after JSON"
    return r

end JsLean.Node
