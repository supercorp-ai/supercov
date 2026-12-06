import JsLean.Node.Num
import JsLean.Node.Text
import JsLean.Node.Hash
import JsLean.Node.Url
import JsLean.Node.Net
import JsLean.Node.Inspect
/-!
# Node platform models

Node built-ins that translated code calls, modelled so they need no recording:

* `URL`, `URLSearchParams` (WHATWG URL Standard; IDNA hosts `unsup`)
* `node:net` `isIP`, `isIPv4`, `isIPv6`, `BlockList`
* `node:crypto` `createHash` (`sha256`, `sha1`, `md5`) and `timingSafeEqual`
* `Buffer` (`from`, `alloc`, `concat`, `isBuffer`, `byteLength`, `toString`, `equals`, indexing),
  `TextEncoder`, `TextDecoder` (UTF-8)
* `JSON.parse`, `encodeURI(Component)`, `decodeURI(Component)`, `parseInt`, `parseFloat`,
  `Number.prototype.toString(radix)` and `Number::toString` for every number
* `node:path` (POSIX): `join`, `resolve`, `normalize`, `isAbsolute`, `dirname`, `basename`, `extname`,
  `relative`, `parse`, `format`, `toNamespacedPath`, `sep`, `delimiter`
* `node:url`: `fileURLToPath`, `pathToFileURL` (POSIX), `format`, and the `URL`/`URLSearchParams`
  re-exports
* `node:util` `format` and `inspect` (default options; primitives, plain objects, arrays), `node:os` `EOL`

Effects (`randomUUID`, `randomBytes`, clocks, `process.cwd()`) return `none`, so they come from
recordings: `path.resolve`, `path.relative` and `url.pathToFileURL` return `none` exactly when they
would read the working directory.

Entry points:
* `platformCall? name this args`: a call by the name the translator emits (`global:URL`,
  `new:global:URL`, `node:net#isIP`, `new:node:net#BlockList`, `global:JSON.parse`, …);
  `none` when not modelled.
* `platformGet? a o k` and `platformMethod? a o m args`: property reads and method calls on the
  objects this module creates. They are `Kind.native "host:<Class>" data`; `isHost` tells them apart
  from built-in functions.
* `numberMethod? x m args` (`toString`) and `numberToStr` (`Number::toString`).
* `platformValue? name`: imported values that are not functions (`node:path#sep`, `node:os#EOL`).

Module names may carry `node:` or not, and members may be named directly, as `default.X` or as `*.X`.
-/
namespace JsLean.Node

/-! ## Objects -/

def isHost (o : Obj) : Option (String × Array Val) :=
  match o.kind with
  | .native n d => if n.startsWith "host:" then some ((n.drop 5).toString, d) else none
  | _ => none

def hostNew (cls : String) (data : Array Val) : JS Val :=
  return .ref (← alloc { kind := .native ("host:" ++ cls) data, props := #[] })

def hostSet (a : Ref) (data : Array Val) : JS Unit := do
  let o ← load a
  match o.kind with
  | .native n _ => store a { o with kind := .native n data }
  | _ => pure ()

/-- A Node error: name, message and `code`. -/
def nodeError {α} (name code msg : String) : JS α := do
  let e ← newError name (.str (S msg))
  if !code.isEmpty then putProp e (S "code") (.str (S code))
  throwVal e

def argType {α} (what : String) : JS α := nodeError "TypeError" "ERR_INVALID_ARG_TYPE" s!"The \"{what}\" argument has an invalid type"

def bytesOfStr (s : Str) : Bytes := s.map (·.toNat.toUInt8)
def strOfBytes (b : Bytes) : Str := b.map (·.toUInt16)

def newBuffer (b : Bytes) : JS Val := hostNew "Buffer" #[.str (strOfBytes b)]
def newU8 (b : Bytes) : JS Val := hostNew "Uint8Array" #[.str (strOfBytes b)]

/-- The bytes of a `Buffer` or `Uint8Array` this module made. -/
def bytesOf? (v : Val) : JS (Option Bytes) := do
  match v with
  | .ref a =>
    match isHost (← load a) with
    | some ("Buffer", #[.str s]) | some ("Uint8Array", #[.str s]) => return some (bytesOfStr s)
    | _ => return none
  | _ => return none

def isBytesObj (v : Val) : JS Bool := do return (← bytesOf? v).isSome

/-! ## Numbers -/

def numberToStr (f : Float) : Str := S (numberToString f)

def numberMethod? (x : Float) (m : String) (args : Array Val) : Option (JS Val) :=
  match m with
  | "toString" => some do
    let r ← match arg args 0 with
      | .undef => pure 10
      | v => do pure (toIntegerOrInf (← toNum v))
    if r < 2 || r > 36 then nodeError "RangeError" "" "toString() radix must be between 2 and 36"
    if r == 10 then return .str (numberToStr x)
    if x.isNaN || x.isInf then return .str (numberToStr x)
    return .str (S (toRadixString x r.toUInt64.toNat))
  | _ => none

/-- ToString with every number exact. -/
def toStrN (v : Val) : JS Str := do
  match v with
  | .num f => return numberToStr f
  | .ref a =>
    match isHost (← load a) with
    | some ("URL", d) => match d[0]? with | some (Val.str h) => return h | _ => unsup "URL"
    | some ("URLSearchParams", _) => unsup "ToString of URLSearchParams"
    | _ => toStr v
  | _ => toStr v

def toNumN (v : Val) : JS Float := do
  match v with
  | .str s => return stringToNumber s
  | _ => toNum v

/-! ## URL -/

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

def parseUrl (input : Str) (base : Option Str) : JS (Option UrlRec) := do
  let b ← match base with
    | none => pure none
    | some bs => match basicParse bs none with
      | .ok r => pure (some (some r))
      | .error .fail => pure (some none)
      | .error (.unsup w) => unsup w
  match b with
  | some none => return none
  | _ =>
  match basicParse input b.join with
  | .ok r => return some r
  | .error .fail => return none
  | .error (.unsup w) => unsup w

def paramsData (url : Val) (ps : Array (Str × Str)) : Array Val :=
  ps.foldl (fun acc (n, v) => (acc.push (.str n)).push (.str v)) #[url]

def pairsOf (d : Array Val) : Array (Str × Str) := Id.run do
  let mut out := #[]
  for k in [0:(d.size - 1) / 2] do
    match d[1 + 2*k]!, d[2 + 2*k]! with
    | .str n, .str v => out := out.push (n, v)
    | _, _ => pure ()
  return out

def newUrl (u : UrlRec) : JS Val := do
  let ua ← alloc { kind := .native "host:URL" #[], props := #[] }
  let ps ← hostNew "URLSearchParams" (paramsData (.ref ua) (formParse (u.query.getD #[])))
  hostSet ua (urlData u ps)
  return .ref ua

def urlArg (v : Val) : JS Str := toStrN v

def invalidUrl {α} (input : Str) : JS α :=
  nodeError "TypeError" "ERR_INVALID_URL" s!"Invalid URL: {input.toString}"

def urlConstruct (args : Array Val) : JS Val := do
  let input ← urlArg (arg args 0)
  let base ← match arg args 1 with
    | .undef => pure none
    | v => some <$> urlArg v
  match ← parseUrl input base with
  | some u => newUrl u
  | none => invalidUrl input

/-- After a `searchParams` change: the URL's query from the list (`none` when it is empty). -/
def paramsUpdate (pa : Ref) (ps : Array (Str × Str)) : JS Unit := do
  let o ← load pa
  let some (_, d) := isHost o | return
  let url := d[0]!
  hostSet pa (paramsData url ps)
  if let .ref ua := url then
    let uo ← load ua
    if let some (_, ud) := isHost uo then
      let u := urlOfData ud
      let q := formSerialize ps
      let u := { u with query := if q.isEmpty then none else some q }
      hostSet ua (urlData u (ud[10]!))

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

/-! ## The dispatch -/

/-- `s.splitOn "#"`, by structural recursion on the characters (`String.splitOn` is well-founded
recursion, which the kernel cannot evaluate), so proofs can evaluate names. -/
def splitHash : List Char → List Char → List String
  | [], cur => [String.ofList cur.reverse]
  | c :: cs, cur => if c == '#' then String.ofList cur.reverse :: splitHash cs [] else splitHash cs (c :: cur)

/-- `(module, path, isNew)` from a translator name: `global:URL`, `new:global:URL`,
`node:net#isIP`, `net#default.isIP`, … (`module` is `global` for globals). -/
def splitName (name : String) : String × String × Bool :=
  let (isNew, rest) := if name.startsWith "new:" then (true, (name.drop 4).toString) else (false, name)
  if rest.startsWith "global:" then ("global", (rest.drop 7).toString, isNew)
  else
    match splitHash rest.toList [] with
    | [m, p] =>
      let m := if m.startsWith "node:" then (m.drop 5).toString else m
      let p := if p.startsWith "default." then (p.drop 8).toString
        else if p.startsWith "*." then (p.drop 2).toString else p
      -- `path` is `path.posix` on POSIX; `path/posix` is the same module
      let m := if m == "path/posix" then "path" else m
      let p := if m == "path" && p.startsWith "posix." then (p.drop 6).toString else p
      (m, p, isNew)
    | _ => ("", rest, isNew)

def strArg (v : Val) (what : String) : JS Str := do
  match v with
  | .str s => return s
  | _ => argType what

def familyOf (v : Val) : JS (Option Nat) := do
  match v with
  | .undef => return some 4
  | .str s =>
    match s.toString.toLower with
    | "ipv4" => return some 4
    | "ipv6" => return some 6
    | _ => return none
  | _ => argType "family"

def invalidAddr {α} (s : Str) : JS α := nodeError "Error" "ERR_INVALID_ADDRESS" s!"Invalid socket address: {s.toString}"

def blockListMethod (a : Ref) (d : Array Val) (m : String) (args : Array Val) : Option (JS Val) :=
  let rules := rulesOfVals d
  let add := fun (r : Rule) => do hostSet a (d ++ r.toVals); return Val.undef
  let addrArg := fun (av fv : Val) => do
    let s ← strArg av "address"
    let some fam ← familyOf fv | nodeError "TypeError" "ERR_INVALID_ARG_VALUE" "The argument 'family' is invalid"
    match parseAddr s fam with
    | some x => pure x
    | none => invalidAddr s
  match m with
  | "addAddress" => some do add (.addr (← addrArg (arg args 0) (arg args 1)))
  | "addRange" => some do
    let s ← addrArg (arg args 0) (arg args 2)
    let e ← addrArg (arg args 1) (arg args 2)
    if bytesCmp s.bytes e.bytes == .gt then nodeError "TypeError" "ERR_INVALID_ARG_VALUE" "The argument 'start' must be <= 'end'"
    add (.range s e)
  | "addSubnet" => some do
    let net ← addrArg (arg args 0) (arg args 2)
    let p ← match arg args 1 with
      | .num f => pure f
      | _ => argType "prefix"
    let lim := if net.fam == 4 then 32.0 else 128.0
    if p.floorK != p || p < 0 || p > lim then nodeError "RangeError" "ERR_OUT_OF_RANGE" "The value of \"prefix\" is out of range."
    add (.subnet net p.toUInt64.toNat)
  | "check" => some do
    let s ← strArg (arg args 0) "address"
    -- `ipv4` (any case) is IPv4; any other family string is IPv6
    let fam ← match arg args 1 with
      | .undef => pure 4
      | .str f => pure (if f.toString.toLower == "ipv4" then 4 else 6)
      | _ => argType "family"
    match parseAddr s fam with
    | none => return .bool false
    | some x => return .bool (rules.any (·.check x))
  | _ => none

def hashMethod (self : Val) (a : Ref) (d : Array Val) (m : String) (args : Array Val) : Option (JS Val) :=
  match d with
  | #[.str algo, .str acc, .bool done] =>
    match m with
    | "update" => some do
      if done then nodeError "Error" "ERR_CRYPTO_HASH_FINALIZED" "Digest already called"
      let more ← match arg args 0 with
        | .str s =>
          let enc ← match arg args 1 with
            | .undef => pure "utf8"
            | .str e => match normEncoding e.toString with
              | some e => pure e
              | none => unsup "an unknown input encoding"
            | _ => unsup "an input encoding that is not a string"
          pure (encodeStr s enc)
        | v => do
          match ← bytesOf? v with
          | some b => pure b
          | none => argType "data"
      hostSet a #[.str algo, .str (acc ++ strOfBytes more), .bool false]
      return self
    | "digest" => some do
      if done then nodeError "Error" "ERR_CRYPTO_HASH_FINALIZED" "Digest already called"
      let some h := hashBytes algo.toString (bytesOfStr acc) | unsup "hash algorithm"
      hostSet a #[.str algo, .str acc, .bool true]
      match arg args 0 with
      | .undef => newBuffer h
      | .str e =>
        match normEncoding e.toString with
        | some "utf16le" | none => unsup "a digest encoding"
        | some e => return .str (decodeBytes h e)
      | _ => newBuffer h
    | _ => none
  | _ => none

def bufferToString (b : Bytes) (args : Array Val) : JS Val := do
  let enc ← match arg args 0 with
    | .undef => pure "utf8"
    | v => do
      let e ← toStrN v
      match normEncoding e.toString with
      | some e => pure e
      | none => nodeError "TypeError" "ERR_UNKNOWN_ENCODING" s!"Unknown encoding: {e.toString}"
  let len := b.size.toFloat
  let st ← match arg args 1 with
    | .undef => pure 0.0
    | v => do
      let f ← toNumN v
      pure (if f < 0 then 0 else if f.isNaN then 0 else f.floorK)
  if st ≥ len && len > 0 then return .str #[]
  let en ← match arg args 2 with
    | .undef => pure len
    | v => do
      let f ← toNumN v
      pure (if f > len then len else if f.isNaN then 0 else (if f < 0 then -((-f).floorK) else f.floorK))
  if en ≤ st then return .str #[]
  return .str (decodeBytes (b.extract st.toUInt64.toNat en.toUInt64.toNat) enc)

def bytesMethod (cls : String) (b : Bytes) (m : String) (args : Array Val) : Option (JS Val) :=
  match m with
  | "toString" => if cls == "Buffer" then some (bufferToString b args) else none
  | "equals" => if cls != "Buffer" then none else some do
    match ← bytesOf? (arg args 0) with
    | some c => return .bool (b == c)
    | none => argType "otherBuffer"
  | "toJSON" => if cls != "Buffer" then none else some do
    newObject #[(S "type", .str (S "Buffer")), (S "data", ← newArray (b.map fun x => .num x.toNat.toFloat))]
  | _ => none

def paramsMethod (a : Ref) (d : Array Val) (m : String) (args : Array Val) : Option (JS Val) :=
  let ps := pairsOf d
  let s := fun (i : Nat) => toStrN (arg args i)
  match m with
  | "get" => some do
    let n ← s 0
    return match ps.find? (·.1 == n) with | some (_, v) => .str v | none => .null
  | "getAll" => some do let n ← s 0; newArray ((ps.filter (·.1 == n)).map (.str ·.2))
  | "has" => some do
    let n ← s 0
    if (arg args 1) matches .undef then return .bool (ps.any (·.1 == n))
    let v ← s 1
    return .bool (ps.any fun (x, y) => x == n && y == v)
  | "append" => some do paramsUpdate a (ps.push (← s 0, ← s 1)); return .undef
  | "set" => some do
    let n ← s 0
    let v ← s 1
    let out := match ps.findIdx? (·.1 == n) with
      | some i => Id.run do
        let mut r : Array (Str × Str) := #[]
        for h : j in [0:ps.size] do
          if j == i then r := r.push (n, v)
          else if ps[j].1 != n then r := r.push ps[j]
        return r
      | none => ps.push (n, v)
    paramsUpdate a out; return .undef
  | "delete" => some do
    let n ← s 0
    let out ← if (arg args 1) matches .undef then pure (ps.filter (·.1 != n))
      else do let v ← s 1; pure (ps.filter fun (x, y) => !(x == n && y == v))
    paramsUpdate a out; return .undef
  | "sort" => some do
    -- stable sort by code units of the name
    let idx := (List.range ps.size).toArray.qsort fun i j => lexLt ps[i]!.1 ps[j]!.1 || (ps[i]!.1 == ps[j]!.1 && i < j)
    paramsUpdate a (idx.map (ps[·]!)); return .undef
  | "toString" => some (return .str (formSerialize ps))
  | "keys" => some (newArray (ps.map (.str ·.1)))
  | "values" => some (newArray (ps.map (.str ·.2)))
  | "entries" => some do newArray (← ps.mapM fun (n, v) => newArray #[.str n, .str v])
  | _ => none

/-- A method call on an object of this module. -/
def platformMethod? (a : Ref) (o : Obj) (m : String) (args : Array Val) : Option (JS Val) :=
  match isHost o with
  | none => none
  | some (cls, d) =>
    match cls with
    | "URL" => match m with
      | "toString" | "toJSON" => some (pure d[0]!)
      | _ => none
    | "URLSearchParams" => paramsMethod a d m args
    | "Buffer" | "Uint8Array" => match d with
      | #[.str s] => bytesMethod cls (bytesOfStr s) m args
      | _ => none
    | "Hash" => hashMethod (.ref a) a d m args
    | "BlockList" => blockListMethod a d m args
    | "TextEncoder" => match m with
      | "encode" => some do
        let s ← match arg args 0 with | .undef => pure #[] | v => toStrN v
        newU8 (utf8Encode s)
      | _ => none
    | "TextDecoder" => match m, d with
      | "decode", #[.bool fatal, .bool ignoreBOM] => some do
        if args.size > 1 && !(arg args 1 matches .undef) then unsup "TextDecoder.decode options"
        let b ← match arg args 0 with
          | .undef => pure #[]
          | v => do match ← bytesOf? v with
            | some b => pure b
            | none => unsup "decoding a value that is not a Buffer or Uint8Array"
        let b := if !ignoreBOM && b.size ≥ 3 && b[0]! == 0xEF && b[1]! == 0xBB && b[2]! == 0xBF then b.extract 3 b.size else b
        match utf8Decode b fatal with
        | some s => return .str s
        | none => nodeError "TypeError" "ERR_ENCODING_INVALID_ENCODED_DATA" "The encoded data was not valid for encoding utf-8"
      | _, _ => none
    | _ => none

/-- A property read on an object of this module (`none`: not a modelled property). -/
def platformGet? (_a : Ref) (o : Obj) (k : Key) : Option (JS Val) :=
  match isHost o with
  | none => none
  | some (cls, d) =>
    let ks := k.toString
    match cls with
    | "URL" => urlGet d ks
    | "URLSearchParams" => if ks == "size" then some (pure (.num (pairsOf d).size.toFloat)) else none
    | "Buffer" | "Uint8Array" => match d with
      | #[.str s] =>
        if ks == "length" || ks == "byteLength" then some (pure (.num s.size.toFloat))
        else match arrayIndexKey k with
          | some i => some (pure (match s[i]? with | some x => .num x.toNat.toFloat | none => .undef))
          | none => none
      | _ => none
    | "BlockList" => if ks == "rules" then some do
        -- Node lists address rules first (from a hash set, so in no fixed order), then subnets and
        -- ranges, newest first
        let rs := (rulesOfVals d).reverse
        let addrs := rs.filter (· matches .addr _)
        let distinct := addrs.foldl (fun (acc : Array String) r => if acc.contains r.str then acc else acc.push r.str) #[]
        if distinct.size > 1 then unsup "listing two or more BlockList address rules (Node keeps them in a hash set)"
        let subnets := rs.filter (· matches .subnet ..)
        let ranges := rs.filter (· matches .range ..)
        newArray ((distinct.map fun x => Val.str (S x)) ++ (subnets ++ ranges).map fun r => .str (S r.str))
      else none
    | "TextEncoder" => if ks == "encoding" then some (pure (.str (S "utf-8"))) else none
    | "TextDecoder" => match ks, d with
      | "encoding", _ => some (pure (.str (S "utf-8")))
      | "fatal", #[f, _] => some (pure f)
      | "ignoreBOM", #[_, i] => some (pure i)
      | _, _ => none
    | _ => none

def bufferFrom (args : Array Val) : JS Val := do
  match arg args 0 with
  | .str s =>
    let enc ← match arg args 1 with
      | .undef => pure "utf8"
      | v => do
        let e ← toStrN v
        match normEncoding e.toString with
        | some e => pure e
        | none => nodeError "TypeError" "ERR_UNKNOWN_ENCODING" s!"Unknown encoding: {e.toString}"
    newBuffer (encodeStr s enc)
  | .ref a =>
    if let some b ← bytesOf? (.ref a) then return ← newBuffer b
    let o ← load a
    if o.kind matches .array then
      let xs ← (arrayElems o).mapM fun v => do
        let f ← toNumN v
        pure ((toInt32 f % 256 + 256) % 256).toNat.toUInt8
      return ← newBuffer xs
    unsup "Buffer.from of this object"
  | _ => argType "first"

def bufferStatic (p : String) (args : Array Val) : Option (JS Val) :=
  match p with
  | "from" => some (bufferFrom args)
  | "alloc" => some do
    if !(arg args 1 matches .undef) then unsup "Buffer.alloc with a fill"
    match arg args 0 with
    | .num f =>
      if f.isNaN || f < 0 || f.floorK != f || f > 9007199254740991 then nodeError "RangeError" "ERR_OUT_OF_RANGE" "The value of \"size\" is out of range."
      if f > 100000000 then unsup "a large Buffer"
      newBuffer (Array.replicate f.toUInt64.toNat 0)
    | _ => argType "size"
  | "isBuffer" => some do
    match arg args 0 with
    | .ref a => return .bool (match isHost (← load a) with | some ("Buffer", _) => true | _ => false)
    | _ => return .bool false
  | "byteLength" => some do
    match arg args 0 with
    | .str s =>
      let enc ← match arg args 1 with
        | .undef => pure "utf8"
        | v => do pure ((normEncoding (← toStrN v).toString).getD "utf8")
      let n := match enc with
        | "latin1" | "ascii" => s.size
        | "utf16le" => 2 * s.size
        | "hex" => s.size / 2
        | "base64" | "base64url" =>
          let b0 := s.size
          let b1 := if b0 > 0 && s[b0 - 1]! == 61 then b0 - 1 else b0
          let b2 := if b1 > 1 && s[b1 - 1]! == 61 then b1 - 1 else b1
          b2 * 3 / 4
        | _ => (utf8Encode s).size
      return .num n.toFloat
    | v => do
      match ← bytesOf? v with
      | some b => return .num b.size.toFloat
      | none => argType "string"
  | "concat" => some do
    let .ref la := arg args 0 | argType "list"
    let lo ← load la
    if !(lo.kind matches .array) then argType "list"
    let mut out : Bytes := #[]
    for v in arrayElems lo do
      match ← bytesOf? v with
      | some b => out := out ++ b
      | none => argType "list[0]"
    match arg args 1 with
    | .undef => newBuffer out
    | .num f =>
      if f.isNaN || f < 0 || f.floorK != f then nodeError "RangeError" "ERR_OUT_OF_RANGE" "The value of \"length\" is out of range."
      let n := f.toUInt64.toNat
      newBuffer (if n ≤ out.size then out.extract 0 n else out ++ Array.replicate (n - out.size) 0)
    | _ => argType "length"
  | _ => none

/-! ## `node:path`, `node:url` helpers, `node:util`, `node:os` -/

def strType {α} (what : String) : JS α :=
  nodeError "TypeError" "ERR_INVALID_ARG_TYPE" s!"The \"{what}\" argument must be of type string"

def pathStr (v : Val) (what : String) : JS Str := do
  match v with
  | .str s => return s
  | _ => strType what

/-- `path.resolve`: `none` when no argument is absolute (that reads `process.cwd()`). -/
def resolveCall (args : Array Val) : Option (JS Val) := Id.run do
  if args.isEmpty then return none
  if args.size == 1 && (match args[0]! with | .str s => s.isEmpty || s == #[dotU] | _ => false) then return none
  let mut strs : Array Str := #[]
  let mut i := args.size
  for _ in [0:args.size] do
    i := i - 1
    match args[i]! with
    | .str p =>
      strs := #[p] ++ strs
      if isAbsPath p then return some (pure (.str ((resolveAbs strs).getD #[])))
    | _ => return some (strType s!"paths[{i}]")
  return none

/-- A `path.format` field: a string, or empty for a falsy value. -/
def fieldStr (o : Val) (k : String) : JS Str := do
  match ← getProp o (S k) with
  | .str s => return s
  | .undef | .null | .bool false => return #[]
  | .num f => if f == 0 || f.isNaN then return #[] else unsup s!"a number in {k}"
  | _ => unsup s!"a non-string {k}"

def isPlainObjArg (v : Val) : JS Bool := do
  match v with
  | .ref a =>
    let o ← load a
    return (o.kind matches .plain) || (o.kind matches .error _) || (isHost o).isSome
  | _ => return false

def pathCall? (p : String) (args : Array Val) : Option (JS Val) :=
  let a0 := arg args 0
  let one := fun (f : Str → Str) => some (do return .str (f (← pathStr a0 "path")))
  match p with
  | "join" => some do
    let mut ss : Array Str := #[]
    for v in args do ss := ss.push (← pathStr v "path")
    return .str (pathJoin ss)
  | "resolve" => resolveCall args
  | "normalize" => one pathNormalize
  | "isAbsolute" => some do return .bool (isAbsPath (← pathStr a0 "path"))
  | "dirname" => one pathDirname
  | "extname" => one pathExtname
  | "basename" => some do
    let suf ← match arg args 1 with
      | .undef => pure none
      | v => some <$> pathStr v "suffix"
    return .str (pathBasename (← pathStr a0 "path") suf)
  | "relative" =>
    match a0, arg args 1 with
    | .str f, .str t => (pathRelative f t).map fun r => pure (.str r)
    | .str _, _ => some (strType "to")
    | _, _ => some (strType "from")
  | "toNamespacedPath" => some (pure a0)
  | "parse" => some do
    let (root, dir, base, ext, name) := pathParse (← pathStr a0 "path")
    newObject #[(S "root", .str root), (S "dir", .str dir), (S "base", .str base), (S "ext", .str ext), (S "name", .str name)]
  | "format" => some do
    let isObj ← match a0 with
      | .ref a => do
        let o ← load a
        pure !((o.kind matches .array) || (o.kind matches .closure ..) || (o.kind matches .classCtor ..))
      | _ => pure false
    if !isObj then nodeError "TypeError" "ERR_INVALID_ARG_TYPE" "The \"pathObject\" argument must be of type object"
    let dir ← fieldStr a0 "dir"
    let root ← fieldStr a0 "root"
    let base ← fieldStr a0 "base"
    let name ← if base.isEmpty then fieldStr a0 "name" else pure #[]
    let ext ← if base.isEmpty then fieldStr a0 "ext" else pure #[]
    return .str (pathFormat dir root base name ext)
  | _ => none

/-- `url.fileURLToPath` (POSIX). -/
def fileURLToPathCall (args : Array Val) : JS Val := do
  if let .ref _ := arg args 1 then
    if truthy (← getProp (arg args 1) (S "windows")) then unsup "fileURLToPath with windows"
  let u ← match arg args 0 with
    | .str s => do
      match ← parseUrl s none with
      | some u => pure u
      | none => invalidUrl s
    | .ref a => do
      match isHost (← load a) with
      | some ("URL", d) => pure (urlOfData d)
      | _ =>
        if truthy (← getProp (.ref a) (S "href")) then unsup "fileURLToPath of a URL-like object"
        nodeError "TypeError" "ERR_INVALID_ARG_TYPE" "The \"path\" argument must be of type string or an instance of URL"
    | _ => nodeError "TypeError" "ERR_INVALID_ARG_TYPE" "The \"path\" argument must be of type string or an instance of URL"
  if u.scheme.toString != "file" then nodeError "TypeError" "ERR_INVALID_URL_SCHEME" "The URL must be of scheme file"
  if !(u.host.getD #[]).isEmpty then nodeError "TypeError" "ERR_INVALID_FILE_URL_HOST" "File URL host must be \"localhost\" or empty on linux"
  let p := u.pathname
  for h : n in [0:p.size] do
    if p[n] == 37 then
      let third := (p[n + 2]?.getD 0).toNat ||| 0x20
      if p[n + 1]? == some 50 && third == 102 then
        nodeError "TypeError" "ERR_INVALID_FILE_URL_PATH" "File URL path must not include encoded / characters"
  if p.contains 37 then return .str (← uriDecode p "") else return .str p

/-- The characters `pathToFileURL` escapes before parsing (`node_url.cc`). -/
def fileUrlEscape (c : UInt16) : Option String :=
  match c.toNat with
  | 0 => "%00" | 9 => "%09" | 10 => "%0A" | 13 => "%0D" | 32 => "%20" | 34 => "%22" | 35 => "%23"
  | 37 => "%25" | 63 => "%3F" | 91 => "%5B" | 92 => "%5C" | 93 => "%5D" | 94 => "%5E" | 124 => "%7C"
  | 126 => "%7E"
  | _ => none

/-- `url.pathToFileURL` (POSIX); `none` for a relative path (it reads `process.cwd()`). -/
def pathToFileURLCall? (args : Array Val) : Option (JS Val) :=
  match arg args 0 with
  | .str fp =>
    match resolveAbs #[fp] with
    | none => none
    | some r => some do
      if let .ref _ := arg args 1 then
        if truthy (← getProp (arg args 1) (S "windows")) then unsup "pathToFileURL with windows"
      let r := if fp.back? == some slashU && r.back? != some slashU then r.push slashU else r
      let esc := r.foldl (fun acc c => match fileUrlEscape c with | some e => acc ++ S e | none => acc.push c) #[]
      match basicParse (S "file://" ++ esc) none with
      | .ok u => newUrl u
      | .error (.unsup w) => unsup w
      | .error .fail => invalidUrl r
  | _ => some (strType "paths[0]")

def noEscapeAuth (c : Nat) : Bool :=
  (48 ≤ c && c ≤ 58) || (65 ≤ c && c ≤ 90) || (97 ≤ c && c ≤ 122) ||
  c == 33 || (39 ≤ c && c ≤ 42) || c == 45 || c == 46 || c == 95 || c == 126

def pctHex (b : Nat) : Str := #[37, hexUpper (b / 16), hexUpper (b % 16)]

/-- `encodeStr(auth, noEscapeAuth, hexTable)` from `internal/querystring`. -/
def encodeAuth (s : Str) : JS Str := do
  let mut out : Str := #[]
  let mut i := 0
  for _ in [0:s.size] do
    if i ≥ s.size then break
    let c := s[i]!.toNat
    if c < 0x80 then
      out := if noEscapeAuth c then out.push s[i]! else out ++ pctHex c
    else if c < 0x800 then
      out := out ++ pctHex (0xC0 ||| (c >>> 6)) ++ pctHex (0x80 ||| (c &&& 0x3F))
    else if c < 0xD800 || c ≥ 0xE000 then
      out := out ++ pctHex (0xE0 ||| (c >>> 12)) ++ pctHex (0x80 ||| ((c >>> 6) &&& 0x3F)) ++ pctHex (0x80 ||| (c &&& 0x3F))
    else
      i := i + 1
      if i ≥ s.size then nodeError "URIError" "ERR_INVALID_URI" "URI malformed"
      let c2 := s[i]!.toNat &&& 0x3FF
      let cp := 0x10000 + (((c &&& 0x3FF) <<< 10) ||| c2)
      out := out ++ pctHex (0xF0 ||| (cp >>> 18)) ++ pctHex (0x80 ||| ((cp >>> 12) &&& 0x3F)) ++
        pctHex (0x80 ||| ((cp >>> 6) &&& 0x3F)) ++ pctHex (0x80 ||| (cp &&& 0x3F))
    i := i + 1
  return out

/-- A legacy `Url` field read with `||` semantics: a string, `#[]` for falsy, a number's text. -/
def legacyField (o : Val) (k : String) : JS Str := do
  match ← getProp o (S k) with
  | .str s => return s
  | .undef | .null | .bool false => return #[]
  | .num f => if f == 0 || f.isNaN then return #[] else return numberToStr f
  | _ => unsup s!"url.format with a non-string {k}"

def slashedProtocols : List String :=
  ["http", "http:", "https", "https:", "ftp", "ftp:", "gopher", "gopher:", "file", "file:", "ws", "ws:", "wss", "wss:"]

/-- `Url.prototype.format` on a plain object. -/
def legacyUrlFormat (o : Val) : JS Str := do
  let mut auth ← legacyField o "auth"
  if !auth.isEmpty then auth := (← encodeAuth auth).push 64
  let mut protocol ← legacyField o "protocol"
  if !protocol.isEmpty && protocol.back? != some 58 then protocol := protocol.push 58
  let mut pathname ← legacyField o "pathname"
  let mut hash ← legacyField o "hash"
  let mut host : Str := #[]
  let mut query : Str := #[]
  let hostF ← legacyField o "host"
  if !hostF.isEmpty then host := auth ++ hostF
  else
    let hostname ← legacyField o "hostname"
    if !hostname.isEmpty then
      let v6 := hostname[0]! == 91 && hostname.back? == some 93
      host := auth ++ (if hostname.contains 58 && !v6 then #[91] ++ hostname ++ #[93] else hostname)
      let port ← legacyField o "port"
      if !port.isEmpty then host := (host.push 58) ++ port
  let queryV ← getProp o (S "query")
  let searchF ← legacyField o "search"
  if let .ref _ := queryV then
    if searchF.isEmpty then unsup "url.format with a query object (querystring.stringify)"
  let _ := query
  let mut search := searchF
  if pathname.contains 35 || pathname.contains 63 then
    pathname := pathname.foldl (fun acc c => if c == 35 then acc ++ S "%23" else if c == 63 then acc ++ S "%3F" else acc.push c) #[]
  let slashes := truthy (← getProp o (S "slashes"))
  if slashes || slashedProtocols.contains protocol.toString then
    if slashes || !host.isEmpty then
      if !pathname.isEmpty && pathname[0]! != 47 then pathname := #[47] ++ pathname
      host := S "//" ++ host
    else if protocol.size ≥ 4 && protocol.extract 0 4 == S "file" then
      host := S "//"
  if search.contains 35 then search := search.foldl (fun acc c => if c == 35 then acc ++ S "%23" else acc.push c) #[]
  if !hash.isEmpty && hash[0]! != 35 then hash := #[35] ++ hash
  if !search.isEmpty && search[0]! != 63 then search := #[63] ++ search
  return protocol ++ host ++ pathname ++ search ++ hash

def urlFormatCall (args : Array Val) : JS Val := do
  match arg args 0 with
  | .str _ => unsup "url.format of a string (legacy url.parse)"
  | .ref a =>
    match isHost (← load a) with
    | some ("URL", d) =>
      let opts := arg args 1
      let mut fragment := true
      let mut unicode := false
      let mut search := true
      let mut auth := true
      if truthy opts then
        let ok ← match opts with
          | .ref oa => do let oo ← load oa; pure !((oo.kind matches .array) || (oo.kind matches .closure ..))
          | _ => pure false
        if !ok then nodeError "TypeError" "ERR_INVALID_ARG_TYPE" "The \"options\" argument must be of type object"
        let rd := fun (k : String) => do
          let v ← getProp opts (S k)
          pure (if v matches .undef || v matches .null then none else some (truthy v))
        if let some b ← rd "fragment" then fragment := b
        if let some b ← rd "unicode" then unicode := b
        if let some b ← rd "search" then search := b
        if let some b ← rd "auth" then auth := b
      let u := urlOfData d
      if unicode then
        if let some h := u.host then
          if (h.toString.toLower.splitOn "xn--").length > 1 then unsup "url.format with unicode (IDNA)"
      let u := if fragment then u else { u with fragment := none }
      let u := if search then u else { u with query := none }
      let u := if auth then u else { u with username := #[], password := #[] }
      return .str u.href
    | some _ => unsup "url.format of a host object"
    | none =>
      let o ← load a
      if !((o.kind matches .plain)) then unsup "url.format of this object"
      return .str (← legacyUrlFormat (.ref a))
  | _ => nodeError "TypeError" "ERR_INVALID_ARG_TYPE" "The \"urlObject\" argument must be one of type object or string"

/-- Calls into `node:path`, `node:url`, `node:util` and `node:os` by module and member. -/
def moduleCall? (m p : String) (isNew : Bool) (args : Array Val) : Option (JS Val) :=
  if isNew then none else
  match m, p with
  | "path", p => pathCall? p args
  | "url", "fileURLToPath" => some (fileURLToPathCall args)
  | "url", "pathToFileURL" => pathToFileURLCall? args
  | "url", "format" => some (urlFormatCall args)
  | "util", "format" => some do return .str (← utilFormat args)
  | "util", "inspect" => some do
    if !(arg args 1 matches .undef) then unsup "util.inspect with options"
    return .str (← inspectWith (arg args 0) 2 false)
  | _, _ => none

/-- A non-function value an import names (`node:path#sep`, `node:os#EOL`); `none` when not modelled. -/
def platformValue? (name : String) : Option Val :=
  let (m, p, _) := splitName name
  match m, p with
  | "path", "sep" => some (.str (S "/"))
  | "path", "delimiter" => some (.str (S ":"))
  | "os", "EOL" => some (.str (S "\n"))
  | "os", "devNull" => some (.str (S "/dev/null"))
  | _, _ => none

/-- A call by the name the translator emits; `none` when not modelled. -/
def platformCall? (name : String) (_this : Val) (args : Array Val) : Option (JS Val) :=
  let (m, p, isNew) := splitName name
  let s0 := fun (f : Str → JS Val) => some (do f (← toStrN (arg args 0)))
  match m, p, isNew with
  -- URL
  | "global", "URL", true | "url", "URL", true => some (urlConstruct args)
  | "global", "URL", false | "url", "URL", false =>
    some (nodeError "TypeError" "" "Class constructor URL cannot be invoked without 'new'")
  | "global", "URL.canParse", false | "url", "URL.canParse", false => some do
    let input ← urlArg (arg args 0)
    let base ← match arg args 1 with | .undef => pure none | v => some <$> urlArg v
    return .bool (← parseUrl input base).isSome
  | "global", "URL.parse", false | "url", "URL.parse", false => some do
    let input ← urlArg (arg args 0)
    let base ← match arg args 1 with | .undef => pure none | v => some <$> urlArg v
    match ← parseUrl input base with
    | some u => newUrl u
    | none => return .null
  | "global", "URLSearchParams", true | "url", "URLSearchParams", true => some do
    let ps ← match arg args 0 with
      | .undef | .null => pure #[]
      | .str s => pure (formParse (if s[0]? == some 63 then s.extract 1 s.size else s))
      | .ref a => do
        let o ← load a
        match o.kind with
        | .array => (arrayElems o).mapM fun e => do
            let .ref ea := e | argType "init"
            let eo ← load ea
            if !(eo.kind matches .array) then argType "init"
            let xs := arrayElems eo
            if xs.size != 2 then nodeError "TypeError" "ERR_INVALID_TUPLE" "Each query pair must be an iterable [name, value] tuple"
            pure (← toStrN xs[0]!, ← toStrN xs[1]!)
        | .plain => o.props.mapM fun (k, v) => do pure (k, ← toStrN v)
        | _ => unsup "URLSearchParams from this object"
      | v => do pure (formParse (← toStrN v))
    hostNew "URLSearchParams" (paramsData .undef ps)
  -- JSON, URI, numbers
  | "global", "JSON.parse", false => some do
    if !(arg args 1 matches .undef) then unsup "JSON.parse with a reviver"
    jsonParseText (← toStrN (arg args 0))
  | "global", "encodeURIComponent", false => s0 fun s => do return .str (← uriEncode s "")
  | "global", "encodeURI", false => s0 fun s => do return .str (← uriEncode s (uriReserved ++ "#"))
  | "global", "decodeURIComponent", false => s0 fun s => do return .str (← uriDecode s "")
  | "global", "decodeURI", false => s0 fun s => do return .str (← uriDecode s (uriReserved ++ "#"))
  | "global", "parseFloat", false | "global", "Number.parseFloat", false => s0 fun s => return .num (parseFloatStr s)
  | "global", "parseInt", false | "global", "Number.parseInt", false => some do
    let s ← toStrN (arg args 0)
    let r ← toNumN (arg args 1)
    match parseIntStr s (toInt32 r) with
    | some v => return .num v
    | none => unsup "parseInt beyond 2^53 in a radix other than 2, 4, 8, 10, 16, 32 (V8's result depends on the CPU)"
  | "global", "Number", false => some do
    if args.isEmpty then return .num 0
    return .num (← toNumN (arg args 0))
  | "global", "String", false => some do
    if args.isEmpty then return .str #[]
    return .str (← toStrN (arg args 0))
  -- Buffer, TextEncoder, TextDecoder
  | "global", p, false | "buffer", p, false =>
    if p.startsWith "Buffer." then bufferStatic (p.drop 7).toString args else none
  | "global", "TextEncoder", true | "util", "TextEncoder", true => some (hostNew "TextEncoder" #[])
  | "global", "TextDecoder", true | "util", "TextDecoder", true => some do
    match arg args 0 with
    | .undef => pure ()
    | v => do
      let isAsciiWs := fun (c : Char) => c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\x0c'
      let l := String.ofList (((← toStrN v).toString.toList.dropWhile isAsciiWs).reverse.dropWhile isAsciiWs).reverse |>.toLower
      if !(l == "utf-8" || l == "utf8" || l == "unicode-1-1-utf-8") then unsup s!"TextDecoder for {l}"
    let (fatal, ignoreBOM) ← match arg args 1 with
      | .undef => pure (false, false)
      | .ref a => do
        let f ← getProp (.ref a) (S "fatal")
        let i ← getProp (.ref a) (S "ignoreBOM")
        pure (truthy f, truthy i)
      | _ => unsup "TextDecoder options"
    hostNew "TextDecoder" #[.bool fatal, .bool ignoreBOM]
  -- node:crypto
  | "crypto", "createHash", false => some do
    let algo ← strArg (arg args 0) "algorithm"
    if !(arg args 1 matches .undef) then unsup "createHash options"
    match hashBytes algo.toString #[] with
    | some _ => hostNew "Hash" #[.str (S algo.toString.toLower), .str #[], .bool false]
    | none => unsup s!"hash algorithm {algo.toString}"
  | "crypto", "timingSafeEqual", false => some do
    let some a ← bytesOf? (arg args 0) | argType "buf1"
    let some b ← bytesOf? (arg args 1) | argType "buf2"
    if a.size != b.size then nodeError "RangeError" "ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH" "Input buffers must have the same byte length"
    return .bool (a == b)
  -- node:net
  | "net", "isIP", false => some do
    let s ← toStrN (arg args 0)
    if ← isIPv4Str s then return .num 4
    if ← isIPv6Str s then return .num 6
    return .num 0
  | "net", "isIPv4", false => some do return .bool (← isIPv4Str (← toStrN (arg args 0)))
  | "net", "isIPv6", false => some do return .bool (← isIPv6Str (← toStrN (arg args 0)))
  | "net", "BlockList", true => some do
    if !(arg args 0 matches .undef) then unsup "BlockList from a handle"
    hostNew "BlockList" #[]
  | "net", "BlockList.isBlockList", false => some do
    match arg args 0 with
    | .ref a => return .bool (match isHost (← load a) with | some ("BlockList", _) => true | _ => false)
    | _ => return .bool false
  | m, p, isNew => moduleCall? m p isNew args

end JsLean.Node
