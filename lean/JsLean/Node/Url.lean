import JsLean.Node.Text
/-!
# The WHATWG URL Standard: the basic URL parser, host parsing, serialisation, and
`application/x-www-form-urlencoded`

Node's `URL` is Ada, which follows the standard. Hosts that need IDNA (non-ASCII, or a label that
starts with `xn--`) are `unsup`: domain-to-ASCII needs the Unicode IDNA tables.
-/
namespace JsLean.Node

inductive UrlErr where
  | fail
  | unsup (why : String)
  deriving Inhabited

abbrev UM := Except UrlErr

structure UrlRec where
  scheme : Str := #[]
  username : Str := #[]
  password : Str := #[]
  /-- Serialised host; `none` is a null host, `some #[]` the empty host. -/
  host : Option Str := none
  port : Option Nat := none
  /-- An opaque path, or the list of segments. -/
  opq : Option Str := none
  path : Array Str := #[]
  query : Option Str := none
  fragment : Option Str := none
  deriving Inhabited

def S (s : String) : Str := Str.ofString s

def specialPort (scheme : Str) : Option (Option Nat) :=
  match scheme.toString with
  | "ftp" => some (some 21)
  | "file" => some none
  | "http" | "ws" => some (some 80)
  | "https" | "wss" => some (some 443)
  | _ => none

def isSpecial (scheme : Str) : Bool := (specialPort scheme).isSome

def isAlpha (c : Nat) : Bool := (65 ≤ c && c ≤ 90) || (97 ≤ c && c ≤ 122)
def isDigitC (c : Nat) : Bool := 48 ≤ c && c ≤ 57
def lowerC (c : Nat) : Nat := if 65 ≤ c && c ≤ 90 then c + 32 else c

/-! ## Percent-encode sets -/

def inC0 (c : Nat) : Bool := c < 0x20 || c > 0x7E
def inFragmentSet (c : Nat) : Bool := inC0 c || c == 32 || c == 34 || c == 60 || c == 62 || c == 96
def inQuerySet (c : Nat) : Bool := inC0 c || c == 32 || c == 34 || c == 35 || c == 60 || c == 62
def inSpecialQuerySet (c : Nat) : Bool := inQuerySet c || c == 39
def inPathSet (c : Nat) : Bool := inQuerySet c || c == 63 || c == 94 || c == 96 || c == 123 || c == 125
def inUserinfoSet (c : Nat) : Bool :=
  inPathSet c || c == 47 || c == 58 || c == 59 || c == 61 || c == 64 || (91 ≤ c && c ≤ 93) || c == 124
def inComponentSet (c : Nat) : Bool := inUserinfoSet c || (36 ≤ c && c ≤ 38) || c == 43 || c == 44
def inFormSet (c : Nat) : Bool := inComponentSet c || c == 33 || (39 ≤ c && c ≤ 41) || c == 126

def pctByte (out : Str) (b : Nat) : Str :=
  (out.push 37 |>.push (hexUpper (b / 16))).push (hexUpper (b % 16))

/-- UTF-8 percent-encode one code point with a set. -/
def pctEncode (out : Str) (c : Nat) (inSet : Nat → Bool) : Str :=
  if !inSet c then pushCp out c
  else (utf8Of c).foldl (fun o b => pctByte o b.toNat) out

def pctEncodeAll (cs : Array Nat) (inSet : Nat → Bool) : Str := cs.foldl (fun o c => pctEncode o c inSet) #[]

def pctDecodeBytes (b : Bytes) : Bytes := Id.run do
  let mut out : Bytes := #[]
  let mut i := 0
  for _ in [0:b.size] do
    if i ≥ b.size then break
    let x := b[i]!.toNat
    if x == 37 && i + 2 < b.size then
      match hexVal? b[i+1]!.toNat, hexVal? b[i+2]!.toNat with
      | some h, some l => out := out.push (h * 16 + l).toUInt8; i := i + 3; continue
      | _, _ => pure ()
    out := out.push b[i]!; i := i + 1
  return out

/-! ## Hosts -/

def forbiddenHost (c : Nat) : Bool :=
  [0, 9, 10, 13, 32, 35, 47, 58, 60, 62, 63, 64, 91, 92, 93, 94, 124].contains c

def forbiddenDomain (c : Nat) : Bool := forbiddenHost c || c ≤ 0x1F || c == 37 || c == 0x7F

/-- IPv4 number parser: value and whether it was validation-error-free; none on failure. -/
def ipv4Number (s : Array Nat) : Option Nat := Id.run do
  if s.isEmpty then return none
  let mut r := 10
  let mut t := s
  if t.size ≥ 2 && t[0]! == 48 && (t[1]! == 120 || t[1]! == 88) then r := 16; t := t.extract 2 t.size
  else if t.size ≥ 2 && t[0]! == 48 then r := 8; t := t.extract 1 t.size
  if t.isEmpty then return some 0
  let mut v := 0
  for c in t do
    match hexVal? c with
    | some d => if d < r && (r == 16 || isDigitC c) then v := v * r + d else return none
    | none => return none
  return some v

def splitOn (s : Array Nat) (sep : Nat) : Array (Array Nat) := Id.run do
  let mut out : Array (Array Nat) := #[]
  let mut cur : Array Nat := #[]
  for c in s do
    if c == sep then out := out.push cur; cur := #[] else cur := cur.push c
  return out.push cur

def endsInNumber (s : Array Nat) : Bool := Id.run do
  let mut parts := splitOn s 46
  if parts.back!.isEmpty then
    if parts.size == 1 then return false
    parts := parts.pop
  let last := parts.back!
  if !last.isEmpty && last.all isDigitC then return true
  return (ipv4Number last).isSome && last.size ≥ 2 && last[0]! == 48 && (last[1]! == 120 || last[1]! == 88)

def ipv4Parse (s : Array Nat) : UM Nat := do
  let mut parts := splitOn s 46
  if parts.back!.isEmpty && parts.size > 1 then parts := parts.pop
  if parts.size > 4 then throw .fail
  let mut nums : Array Nat := #[]
  for p in parts do
    match ipv4Number p with
    | some n => nums := nums.push n
    | none => throw .fail
  for i in [0:nums.size - 1] do
    if nums[i]! > 255 then throw .fail
  if nums.back! ≥ 256 ^ (5 - nums.size) then throw .fail
  let mut ipv4 := nums.back!
  for i in [0:nums.size - 1] do ipv4 := ipv4 + nums[i]! * 256 ^ (3 - i)
  return ipv4

def ipv4Serialize (n : Nat) : Str :=
  S s!"{n / 16777216 % 256}.{n / 65536 % 256}.{n / 256 % 256}.{n % 256}"

def ipv6Parse (s : Array Nat) : UM (Array Nat) := do
  let mut addr : Array Nat := Array.replicate 8 0
  let mut piece := 0
  let mut compress : Option Nat := none
  let mut p := 0
  let at_ := fun (i : Nat) => s[i]?
  if at_ p == some 58 then
    if at_ (p + 1) != some 58 then throw .fail
    p := p + 2; piece := piece + 1; compress := some piece
  for _ in [0:s.size + 1] do
    let some c := at_ p | break
    if piece == 8 then throw .fail
    if c == 58 then
      if compress.isSome then throw .fail
      p := p + 1; piece := piece + 1; compress := some piece
      continue
    let mut value := 0
    let mut len := 0
    for _ in [0:4] do
      if !(len < 4 && ((at_ p).bind hexVal?).isSome) then break
      value := value * 16 + ((at_ p).bind hexVal?).get!; p := p + 1; len := len + 1
    if at_ p == some 46 then
      if len == 0 then throw .fail
      p := p - len
      if piece > 6 then throw .fail
      let mut seen := 0
      for _ in [0:s.size + 1] do
        let some c := at_ p | break
        let mut v4 : Option Nat := none
        if seen > 0 then
          if c == 46 && seen < 4 then p := p + 1 else throw .fail
        match at_ p with
        | some d => if !isDigitC d then throw .fail
        | none => throw .fail
        for _ in [0:s.size + 1] do
          match at_ p with
          | some d =>
            if !isDigitC d then break
            let n := d - 48
            match v4 with
            | none => v4 := some n
            | some 0 => throw .fail
            | some x => v4 := some (x * 10 + n)
            if v4.get! > 255 then throw .fail
            p := p + 1
          | none => break
        addr := addr.set! piece (addr[piece]! * 256 + v4.get!)
        seen := seen + 1
        if seen == 2 || seen == 4 then piece := piece + 1
      if seen != 4 then throw .fail
      break
    else if at_ p == some 58 then
      p := p + 1
      if at_ p == none then throw .fail
    else if (at_ p).isSome then throw .fail
    addr := addr.set! piece value
    piece := piece + 1
  match compress with
  | some cmp =>
    let mut swaps := piece - cmp
    piece := 7
    for _ in [0:8] do
      if piece == 0 || swaps == 0 then break
      let j := cmp + swaps - 1
      let tmp := addr[piece]!
      addr := (addr.set! piece addr[j]!).set! j tmp
      piece := piece - 1; swaps := swaps - 1
  | none => if piece != 8 then throw .fail
  return addr

def hexLower (n : Nat) : String := String.ofList (Nat.toDigits 16 n)

def ipv6Serialize (a : Array Nat) : Str := Id.run do
  -- first longest run of two or more zero pieces
  let mut best : Option Nat := none
  let mut bestLen := 1
  let mut i := 0
  for _ in [0:9] do
    if !(i < 8) then break
    if a[i]! == 0 then
      let mut j := i
      for _ in [0:8] do
        if !(j < 8 && a[j]! == 0) then break
        j := j + 1
      if j - i > bestLen then best := some i; bestLen := j - i
      i := j
    else i := i + 1
  let mut out := "["
  let mut ignore0 := false
  for k in [0:8] do
    if ignore0 && a[k]! == 0 then continue
    ignore0 := false
    if best == some k then
      out := out ++ (if k == 0 then "::" else ":")
      ignore0 := true
      continue
    out := out ++ hexLower a[k]!
    if k != 7 then out := out ++ ":"
  return S (out ++ "]")

/-- The host parser; the result is the serialised host. -/
def hostParse (input : Array Nat) (isOpaque : Bool) : UM Str := do
  if input[0]? == some 91 then
    if input.back? != some 93 then throw .fail
    return ipv6Serialize (← ipv6Parse (input.extract 1 (input.size - 1)))
  if isOpaque then
    if input.any forbiddenHost then throw .fail
    return pctEncodeAll input inC0
  let bytes := pctDecodeBytes ((input.map fun c => utf8Of c).foldl (· ++ ·) #[])
  let domain := codePoints ((utf8Decode bytes).getD #[])
  if domain.any (· ≥ 0x80) then throw (.unsup "an internationalised domain name (IDNA)")
  let ascii := domain.map lowerC
  if (splitOn ascii 46).any fun l => l.size ≥ 4 && l.extract 0 4 == #[120, 110, 45, 45] then
    throw (.unsup "a punycode (xn--) label (IDNA)")
  if ascii.isEmpty then throw .fail
  if ascii.any forbiddenDomain then throw .fail
  if endsInNumber ascii then return ipv4Serialize (← ipv4Parse ascii)
  return ascii.map (·.toUInt16)

/-! ## The basic URL parser -/

inductive St where
  | schemeStart | scheme | noScheme | specialRelOrAuth | pathOrAuth | relative | relativeSlash
  | specialAuthSlashes | specialAuthIgnoreSlashes | authority | host | port | file | fileSlash
  | fileHost | pathStart | path | opaquePath | query | fragment
  deriving BEq, Inhabited

def isWinLetter (a b : Nat) : Bool := isAlpha a && (b == 58 || b == 124)

def startsWithWinLetter (s : Array Nat) (i : Nat) : Bool :=
  s.size ≥ i + 2 && isWinLetter s[i]! s[i+1]! &&
    (s.size == i + 2 || [47, 92, 63, 35].contains s[i+2]!)

def isNormWinLetter (seg : Str) : Bool := seg.size == 2 && isAlpha seg[0]!.toNat && seg[1]!.toNat == 58

def lowerStr (s : Str) : String := Str.toString (s.map fun u => (lowerC u.toNat).toUInt16)

def isSingleDot (s : Str) : Bool := let t := lowerStr s; t == "." || t == "%2e"
def isDoubleDot (s : Str) : Bool := let t := lowerStr s; t == ".." || t == ".%2e" || t == "%2e." || t == "%2e%2e"

def UrlRec.shorten (u : UrlRec) : UrlRec :=
  if u.scheme.toString == "file" && u.path.size == 1 && isNormWinLetter u.path[0]! then u
  else { u with path := u.path.pop }

/-- Input preprocessing: USVString, strip C0-or-space at both ends, remove tab and newlines. -/
def preprocess (s : Str) : Array Nat := Id.run do
  let cs := (codePoints s).map fun c => if isSurrogate c then 0xFFFD else c
  let mut a := 0
  let mut b := cs.size
  for _ in [0:cs.size + 1] do
    if !(a < b && cs[a]! ≤ 0x20) then break
    a := a + 1
  for _ in [0:cs.size + 1] do
    if !(b > a && cs[b - 1]! ≤ 0x20) then break
    b := b - 1
  return (cs.extract a b).filter fun c => c != 9 && c != 10 && c != 13

def basicParse (raw : Str) (base : Option UrlRec) : UM UrlRec := do
  let input := preprocess raw
  let len := input.size
  let mut url : UrlRec := {}
  let mut st := St.schemeStart
  let mut buf : Array Nat := #[]
  let mut atSeen := false
  let mut inBrackets := false
  let mut pwSeen := false
  let mut p : Int := 0
  let remStarts := fun (q : Int) (c : Nat) => input[(q + 1).toNat]? == some c
  for _ in [0:8 * len + 16] do
    let c : Option Nat := if p < 0 then none else input[p.toNat]?
    let special := isSpecial url.scheme
    match st with
    | .schemeStart =>
      match c with
      | some x => if isAlpha x then buf := buf.push (lowerC x); st := .scheme else st := .noScheme; p := p - 1
      | none => st := .noScheme; p := p - 1
    | .scheme =>
      match c with
      | some x =>
        if isAlpha x || isDigitC x || x == 43 || x == 45 || x == 46 then buf := buf.push (lowerC x)
        else if x == 58 then
          url := { url with scheme := buf.map (·.toUInt16) }
          buf := #[]
          if url.scheme.toString == "file" then st := .file
          else if isSpecial url.scheme && base.isSome && (base.map (·.scheme)) == some url.scheme then st := .specialRelOrAuth
          else if isSpecial url.scheme then st := .specialAuthSlashes
          else if remStarts p 47 then st := .pathOrAuth; p := p + 1
          else url := { url with opq := some #[] }; st := .opaquePath
        else buf := #[]; st := .noScheme; p := -1
      | none => buf := #[]; st := .noScheme; p := -1
    | .noScheme =>
      match base with
      | none => throw .fail
      | some b =>
        if b.opq.isSome && c != some 35 then throw .fail
        if b.opq.isSome then
          url := { url with scheme := b.scheme, opq := b.opq, query := b.query, fragment := some #[] }
          st := .fragment
        else if b.scheme.toString != "file" then st := .relative; p := p - 1
        else st := .file; p := p - 1
    | .specialRelOrAuth =>
      if c == some 47 && remStarts p 47 then st := .specialAuthIgnoreSlashes; p := p + 1
      else st := .relative; p := p - 1
    | .pathOrAuth =>
      if c == some 47 then st := .authority else st := .path; p := p - 1
    | .relative =>
      let b := base.get!
      url := { url with scheme := b.scheme }
      if c == some 47 then st := .relativeSlash
      else if isSpecial url.scheme && c == some 92 then st := .relativeSlash
      else
        url := { url with username := b.username, password := b.password, host := b.host, port := b.port,
                          path := b.path, query := b.query }
        if c == some 63 then url := { url with query := some #[] }; st := .query
        else if c == some 35 then url := { url with fragment := some #[] }; st := .fragment
        else if c.isSome then
          url := { url.shorten with query := none }
          st := .path; p := p - 1
    | .relativeSlash =>
      if isSpecial url.scheme && (c == some 47 || c == some 92) then st := .specialAuthIgnoreSlashes
      else if c == some 47 then st := .authority
      else
        let b := base.get!
        url := { url with username := b.username, password := b.password, host := b.host, port := b.port }
        st := .path; p := p - 1
    | .specialAuthSlashes =>
      if c == some 47 && remStarts p 47 then st := .specialAuthIgnoreSlashes; p := p + 1
      else st := .specialAuthIgnoreSlashes; p := p - 1
    | .specialAuthIgnoreSlashes =>
      if c != some 47 && c != some 92 then st := .authority; p := p - 1
    | .authority =>
      if c == some 64 then
        if atSeen then buf := #[37, 52, 48] ++ buf
        atSeen := true
        for x in buf do
          if x == 58 && !pwSeen then pwSeen := true; continue
          if pwSeen then url := { url with password := pctEncode url.password x inUserinfoSet }
          else url := { url with username := pctEncode url.username x inUserinfoSet }
        buf := #[]
      else if c == none || c == some 47 || c == some 63 || c == some 35 || (special && c == some 92) then
        if atSeen && buf.isEmpty then throw .fail
        p := p - (buf.size + 1 : Nat)
        buf := #[]
        st := .host
      else buf := buf.push c.get!
    | .host =>
      if c == some 58 && !inBrackets then
        if buf.isEmpty then throw .fail
        url := { url with host := some (← hostParse buf (!special)) }
        buf := #[]; st := .port
      else if c == none || c == some 47 || c == some 63 || c == some 35 || (special && c == some 92) then
        p := p - 1
        if special && buf.isEmpty then throw .fail
        url := { url with host := some (← hostParse buf (!special)) }
        buf := #[]; st := .pathStart
      else
        if c == some 91 then inBrackets := true
        if c == some 93 then inBrackets := false
        buf := buf.push c.get!
    | .port =>
      match c with
      | some x =>
        if isDigitC x then buf := buf.push x
        else if x == 47 || x == 63 || x == 35 || (special && x == 92) then
          if !buf.isEmpty then
            let n := buf.foldl (fun a d => a * 10 + (d - 48)) 0
            if n > 65535 then throw .fail
            url := { url with port := if (specialPort url.scheme).join == some n then none else some n }
            buf := #[]
          st := .pathStart; p := p - 1
        else throw .fail
      | none =>
        if !buf.isEmpty then
          let n := buf.foldl (fun a d => a * 10 + (d - 48)) 0
          if n > 65535 then throw .fail
          url := { url with port := if (specialPort url.scheme).join == some n then none else some n }
          buf := #[]
        st := .pathStart; p := p - 1
    | .file =>
      url := { url with scheme := S "file", host := some #[] }
      if c == some 47 || c == some 92 then st := .fileSlash
      else if base.isSome && base.get!.scheme.toString == "file" then
        let b := base.get!
        url := { url with host := b.host, path := b.path, query := b.query }
        if c == some 63 then url := { url with query := some #[] }; st := .query
        else if c == some 35 then url := { url with fragment := some #[] }; st := .fragment
        else if c.isSome then
          url := { url with query := none }
          if !startsWithWinLetter input p.toNat then url := url.shorten
          else url := { url with path := #[] }
          st := .path; p := p - 1
      else st := .path; p := p - 1
    | .fileSlash =>
      if c == some 47 || c == some 92 then st := .fileHost
      else
        if base.isSome && base.get!.scheme.toString == "file" then
          let b := base.get!
          url := { url with host := b.host }
          if !startsWithWinLetter input p.toNat && b.path.size > 0 && isNormWinLetter b.path[0]! then
            url := { url with path := url.path.push b.path[0]! }
        st := .path; p := p - 1
    | .fileHost =>
      if c == none || c == some 47 || c == some 92 || c == some 63 || c == some 35 then
        p := p - 1
        if buf.size == 2 && isWinLetter buf[0]! buf[1]! then st := .path
        else if buf.isEmpty then url := { url with host := some #[] }; st := .pathStart
        else
          let h ← hostParse buf (!special)
          url := { url with host := some (if h.toString == "localhost" then #[] else h) }
          buf := #[]; st := .pathStart
      else buf := buf.push c.get!
    | .pathStart =>
      if special then
        st := .path
        if c != some 47 && c != some 92 then p := p - 1
      else if c == some 63 then url := { url with query := some #[] }; st := .query
      else if c == some 35 then url := { url with fragment := some #[] }; st := .fragment
      else if c.isSome then
        st := .path
        if c != some 47 then p := p - 1
    | .path =>
      if c == none || c == some 47 || (special && c == some 92) || c == some 63 || c == some 35 then
        let seg : Str := buf.map (·.toUInt16)
        let slash := c == some 47 || (special && c == some 92)
        if isDoubleDot seg then
          url := url.shorten
          if !slash then url := { url with path := url.path.push #[] }
        else if isSingleDot seg && !slash then url := { url with path := url.path.push #[] }
        else if !isSingleDot seg then
          let seg := if url.scheme.toString == "file" && url.path.isEmpty && seg.size == 2 && isWinLetter seg[0]!.toNat seg[1]!.toNat
            then seg.set! 1 58 else seg
          url := { url with path := url.path.push seg }
        buf := #[]
        if c == some 63 then url := { url with query := some #[] }; st := .query
        if c == some 35 then url := { url with fragment := some #[] }; st := .fragment
      else
        -- the buffer holds already-encoded text here
        buf := buf ++ (pctEncode #[] c.get! inPathSet).map (·.toNat)
    | .opaquePath =>
      match c with
      | some 63 => url := { url with query := some #[] }; st := .query
      | some 35 => url := { url with fragment := some #[] }; st := .fragment
      | some 32 =>
        let nxt := input[(p + 1).toNat]?
        let enc := if nxt == some 63 || nxt == some 35 then S "%20" else S " "
        url := { url with opq := some (url.opq.getD #[] ++ enc) }
      | some x => url := { url with opq := some (pctEncode (url.opq.getD #[]) x inC0) }
      | none => pure ()
    | .query =>
      if c == some 35 || c == none then
        let set := if special then inSpecialQuerySet else inQuerySet
        url := { url with query := some (url.query.getD #[] ++ pctEncodeAll buf set) }
        buf := #[]
        if c == some 35 then url := { url with fragment := some #[] }; st := .fragment
      else buf := buf.push c.get!
    | .fragment =>
      if let some x := c then url := { url with fragment := some (pctEncode (url.fragment.getD #[]) x inFragmentSet) }
    if p ≥ (len : Int) then break
    p := p + 1
  return url

/-! ## Serialising -/

def UrlRec.pathname (u : UrlRec) : Str :=
  match u.opq with
  | some o => o
  | none => u.path.foldl (fun acc seg => acc.push 47 ++ seg) #[]

def UrlRec.hostStr (u : UrlRec) : Str :=
  match u.host with
  | none => #[]
  | some h => match u.port with
    | some n => h ++ S (":" ++ toString n)
    | none => h

def UrlRec.href (u : UrlRec) (excludeFragment := false) : Str := Id.run do
  let mut out := u.scheme.push 58
  if let some h := u.host then
    out := out ++ S "//"
    if !u.username.isEmpty || !u.password.isEmpty then
      out := out ++ u.username
      if !u.password.isEmpty then out := out.push 58 ++ u.password
      out := out.push 64
    out := out ++ h
    if let some n := u.port then out := out ++ S (":" ++ toString n)
  if u.host.isNone && u.opq.isNone && u.path.size > 1 && u.path[0]!.isEmpty then out := out ++ S "/."
  out := out ++ u.pathname
  if let some q := u.query then out := out.push 63 ++ q
  if !excludeFragment then
    if let some f := u.fragment then out := out.push 35 ++ f
  return out

def UrlRec.origin (u : UrlRec) : Str :=
  match u.scheme.toString with
  | "http" | "https" | "ws" | "wss" | "ftp" => u.scheme ++ S "://" ++ u.hostStr
  | "blob" =>
    match basicParse u.pathname none with
    | .ok inner =>
      if inner.scheme.toString == "http" || inner.scheme.toString == "https" then inner.scheme ++ S "://" ++ inner.hostStr
      else S "null"
    | .error _ => S "null"
  | _ => S "null"

/-! ## application/x-www-form-urlencoded -/

def formParse (s : Str) : Array (Str × Str) := Id.run do
  let bytes := utf8Encode s
  let mut out : Array (Str × Str) := #[]
  let mut seqs : Array Bytes := #[]
  let mut cur : Bytes := #[]
  for b in bytes do
    if b == 38 then seqs := seqs.push cur; cur := #[] else cur := cur.push b
  seqs := seqs.push cur
  for sq in seqs do
    if sq.isEmpty then continue
    let (n, v) := match sq.findIdx? (· == 61) with
      | some i => (sq.extract 0 i, sq.extract (i + 1) sq.size)
      | none => (sq, #[])
    let plus := fun (x : Bytes) => x.map fun b => if b == 43 then 32 else b
    let dec := fun (x : Bytes) => (utf8Decode (pctDecodeBytes (plus x))).getD #[]
    out := out.push (dec n, dec v)
  return out

def formEncode (s : Str) : Str :=
  (utf8Encode s).foldl (fun o b =>
    let x := b.toNat
    if x == 32 then o.push 43
    else if isAlpha x || isDigitC x || x == 42 || x == 45 || x == 46 || x == 95 then o.push x.toUInt16
    else pctByte o x) #[]

def formSerialize (ps : Array (Str × Str)) : Str := Id.run do
  let mut out : Str := #[]
  for h : i in [0:ps.size] do
    if i > 0 then out := out.push 38
    out := out ++ formEncode ps[i].1 ++ #[61] ++ formEncode ps[i].2
  return out

/-! ## `URL` and `URLSearchParams` objects' data -/

/-- `URL` data: href, then the record's parts. -/
def urlData (u : UrlRec) (params : Val) : Array Val :=
  let o := fun (x : Option Str) => match x with | some s => Val.str s | none => Val.null
  #[.str u.href, .str u.scheme, .str u.username, .str u.password, o u.host,
    (match u.port with | some n => .num n.toFloat | none => .null),
    o u.opq, .str (u.path.foldl (fun acc seg => acc ++ seg.push 0xFFFF) #[]),
    o u.query, o u.fragment, params]

/-- Path segments are stored joined by U+FFFF (never raw in a segment: it is percent-encoded). -/
def splitSegs (s : Str) : Array Str := Id.run do
  let mut out : Array Str := #[]
  let mut cur : Str := #[]
  for u in s do
    if u == 0xFFFF then out := out.push cur; cur := #[] else cur := cur.push u
  return out

def urlOfData (d : Array Val) : UrlRec :=
  let s := fun (i : Nat) => match d[i]? with | some (Val.str x) => x | _ => #[]
  let o := fun (i : Nat) => match d[i]? with | some (Val.str x) => some x | _ => none
  { scheme := s 1, username := s 2, password := s 3, host := o 4,
    port := (match d[5]? with | some (Val.num f) => some f.toUInt64.toNat | _ => none),
    opq := o 6, path := splitSegs (s 7), query := o 8, fragment := o 9 }

def paramsData (url : Val) (ps : Array (Str × Str)) : Array Val :=
  ps.foldl (fun acc (n, v) => (acc.push (.str n)).push (.str v)) #[url]

def pairsOf (d : Array Val) : Array (Str × Str) := Id.run do
  let mut out := #[]
  for k in [0:(d.size - 1) / 2] do
    match d[1 + 2*k]!, d[2 + 2*k]! with
    | .str n, .str v => out := out.push (n, v)
    | _, _ => pure ()
  return out

def urlGet (d : Array Val) (k : String) : Option (JS Val) :=
  let u := urlOfData d
  let str := fun (s : Str) => some (pure (Val.str s))
  match k with
  | "href" => str u.href
  | "origin" => str u.origin
  | "protocol" => str (u.scheme.push 58)
  | "username" => str u.username
  | "password" => str u.password
  | "host" => str u.hostStr
  | "hostname" => str (u.host.getD #[])
  | "port" => str (match u.port with | some n => S (toString n) | none => #[])
  | "pathname" => str u.pathname
  | "search" => str (match u.query with | some q => if q.isEmpty then #[] else q.push 0 |>.pop |> (#[63] ++ ·) | none => #[])
  | "hash" => str (match u.fragment with | some f => if f.isEmpty then #[] else #[35] ++ f | none => #[])
  | "searchParams" => some (pure d[10]!)
  | _ => none

end JsLean.Node
