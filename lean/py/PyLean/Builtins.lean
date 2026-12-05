import PyLean.Runtime
/-!
# Built-in functions, types and methods

`runBuiltin` is what `Dispatch` calls for a `Callee.builtin`.
-/
namespace PyLean

def argN (args : Array Val) (i : Nat) (fname : String) : HeapM Val :=
  match args[i]? with
  | some v => pure v
  | none => unsup s!"{fname}() called with too few arguments"

def kwOr (kw : Array (String × Val)) (k : String) (dflt : Val) : Val := (lookupStr kw k).getD dflt

/-- Positional argument `i`, or keyword `k`, or the default. -/
def argOr (args : Array Val) (kw : Array (String × Val)) (i : Nat) (k : String) (dflt : Val) : Val :=
  match args[i]? with
  | some v => v
  | none => kwOr kw k dflt

def strOf (v : Val) (what : String) : HeapM String := do
  match v with
  | .str s => return s
  | _ => throwPy "TypeError" s!"{what} must be str, not {← typeName v}"

def chars (s : String) : Array Char := s.toList.toArray
def ofChars (cs : Array Char) : String := String.ofList cs.toList

/-- `bytes`/`bytearray` argument of a bytes method (a "bytes-like object"). -/
def bytesArg (v : Val) : HeapM Bytes := do
  match ← bytesOf? v with
  | some b => return b
  | none => throwPy "TypeError" s!"a bytes-like object is required, not '{← typeName v}'"

def intArg (v : Val) (what : String := "") : HeapM Int := do
  match asInt? v with
  | some i => return i
  | none => throwPy "TypeError" s!"'{← typeName v}' object cannot be interpreted as an integer{what}"

/-- Optional `start`/`end` slice bounds of `find`/`startswith`/… -/
def bounds (len : Nat) (lo hi : Val) : HeapM (Nat × Nat) := do
  let conv := fun (v : Val) (dflt : Int) => do
    match v with
    | .none => pure dflt
    | v =>
      let i ← intArg v
      let i := if i < 0 then max 0 (i + len) else min i len
      pure i
  let s ← conv lo 0
  let e ← conv hi len
  return (s.toNat, e.toNat)

/-! ## `int()`, `bytes()`, `str()` constructors -/

def intOfText (d : Dispatch) (orig : Val) (cs : List Nat) (base : Int) : PY Val := do
  if base != 0 && (base < 2 || base > 36) then throwPy "ValueError" "int() base must be >= 2 and <= 36, or 0"
  match parseIntText cs base.toNat with
  | .ok i => return .int i
  | .error (some why) => unsup why
  | .error none =>
    throwPy "ValueError" s!"invalid literal for int() with base {base}: {← reprV d orig}"

def intCtor (d : Dispatch) (args : Array Val) (kw : Array (String × Val)) : PY Val := do
  let x := argOr args kw 0 "x" .unbound
  let base := argOr args kw 1 "base" .unbound
  match x with
  | .unbound => if base matches .unbound then return .int 0 else throwPy "TypeError" "int() missing string argument"
  | _ =>
  match base with
  | .unbound =>
    match x with
    | .int i => return .int i
    | .bool b => return .int (if b then 1 else 0)
    | .float f =>
      if f.isNaN then throwPy "ValueError" "cannot convert float NaN to integer"
      if f.isInf then throwPy "OverflowError" "cannot convert float infinity to integer"
      match floatInt (if f < 0 then f.ceil else f.floor) with
      | some i => return .int i
      | none => unsup "int of a float"
    | .str s => intOfText d x (s.toList.map (·.toNat)) 10
    | _ =>
      match ← bytesOf? x with
      | some b => intOfText d x (b.toList.map (·.toNat)) 10
      | none => unsup s!"int() of a {← typeName x}"
  | b =>
    let base ← intArg b
    match x with
    | .str s => intOfText d x (s.toList.map (·.toNat)) base
    | _ =>
      match ← bytesOf? x with
      | some bs => intOfText d x (bs.toList.map (·.toNat)) base
      | none => throwPy "TypeError" "int() can't convert non-string with explicit base"

def encodeStr (s : String) (enc : String) (errors : String) : HeapM Bytes := do
  if errors != "strict" then unsup s!"encode errors={errors}"
  let encl := enc.toLower.replace "_" "-"
  if encl == "ascii" || encl == "us-ascii" || encl == "latin-1" || encl == "latin1" || encl == "iso-8859-1" then
    let limit := if encl.startsWith "l" || encl.startsWith "i" then 256 else 128
    let cs := chars s
    for i in [0:cs.size] do
      if cs[i]!.toNat ≥ limit then
        let c := cs[i]!.toNat
        let codec := if limit == 128 then "ascii" else "latin-1"
        let rng := if limit == 128 then "128" else "256"
        throw (.raise (← alloc (.inst (.bi "UnicodeEncodeError") #[("args", .tuple #[.str codec, .str s, .int i, .int (i + 1), .str s!"ordinal not in range({rng})"])])))
    return cs.map (·.toNat.toUInt8)
  if encl == "utf-8" || encl == "utf8" then return s.toUTF8.toList.toArray
  unsup s!"encoding {enc}"

def decodeBytes (b : Bytes) (enc : String) (errors : String) : HeapM String := do
  if errors != "strict" then unsup s!"decode errors={errors}"
  let encl := enc.toLower.replace "_" "-"
  if encl == "latin-1" || encl == "latin1" || encl == "iso-8859-1" then return Bytes.toLatin1 b
  if encl == "ascii" || encl == "us-ascii" then
    if b.all (·.toNat < 128) then return Bytes.toLatin1 b
    unsup "ascii decode error"
  if encl == "utf-8" || encl == "utf8" then
    match String.fromUTF8? (ByteArray.mk b) with
    | some s => return s
    | none => unsup "utf-8 decode error"
  unsup s!"decoding {enc}"

def bytesCtor (d : Dispatch) (args : Array Val) (kw : Array (String × Val)) : PY Bytes := do
  let x := argOr args kw 0 "source" .unbound
  let enc := argOr args kw 1 "encoding" .unbound
  let errs := argOr args kw 2 "errors" .unbound
  match x with
  | .unbound => return #[]
  | .str s =>
    match enc with
    | .unbound => throwPy "TypeError" "string argument without an encoding"
    | e => encodeStr s (← strOf e "encoding") (match errs with | .str x => x | _ => "strict")
  | _ =>
    if !(enc matches .unbound) then throwPy "TypeError" "encoding without a string argument"
    if let some b ← bytesOf? x then return b
    if let some n := asInt? x then
      if n < 0 then throwPy "ValueError" "negative count"
      return Array.replicate n.toNat 0
    if ← isUserObj x then
      if let some r ← callSpecial d x "__bytes__" #[] then
        match r with
        | .bytes b => return b
        | _ => throwPy "TypeError" s!"__bytes__ returned non-bytes (type {← typeName r})"
    let xs ← iterAll d x
    let mut out := #[]
    for v in xs do out := out.push (← byteOf v)
    return out

/-! ## Sorting (stable, `<` only) -/

def mergeSortM (lt : Val → Val → PY Bool) (xs : Array Val) : PY (Array Val) := do
  -- bottom-up merge sort: stable, and uses only `<` like list.sort
  let mut cur := xs
  let mut width := 1
  for _ in [0:64] do
    if width ≥ cur.size then break
    let mut out := #[]
    let mut i := 0
    while i < cur.size do
      let mid := min (i + width) cur.size
      let hi := min (i + 2 * width) cur.size
      let mut a := i
      let mut b := mid
      while a < mid && b < hi do
        if ← lt cur[b]! cur[a]! then out := out.push cur[b]!; b := b + 1
        else out := out.push cur[a]!; a := a + 1
      out := out ++ cur.extract a mid ++ cur.extract b hi
      i := hi
    cur := out
    width := width * 2
  return cur

def sortVals (d : Dispatch) (xs : Array Val) (key : Val) (reverse : Bool) : PY (Array Val) := do
  let keyed ← if key matches .none then pure (xs.map fun x => (x, x))
    else xs.mapM fun x => do pure (x, ← callV d key #[x])
  for (_, k) in keyed do
    if ← isUserObj k then unsup "sorting values with user-defined comparison (call order differs from timsort)"
  let idx := (Array.range keyed.size).map fun (i : Nat) => Val.int (Int.ofNat i)
  let input := if reverse then idx.reverse else idx
  let lt := fun (a b : Val) => do
    let ka := keyed[(asInt? a).get!.toNat]!.2
    let kb := keyed[(asInt? b).get!.toNat]!.2
    truthy d (← richCmp d "<" ka kb)
  let sorted ← mergeSortM lt input
  let res := sorted.map fun i => keyed[(asInt? i).get!.toNat]!.1
  return if reverse then res.reverse else res

/-! ## Instantiation -/

/-- `cls(*args, **kw)` for a translated class (`type.__call__`). -/
def instantiate (d : Dispatch) (cls : Val) (args : Array Val) (kw : Array (String × Val)) : PY Val := do
  let some ci ← classInfo cls | callV d cls args kw
  if (← lookupUser (← mroOf ci.metacls) "__call__").isSome then
    unsup "a metaclass __call__"
  let newF ← match ← lookupMro ci.mro "__new__" with
    | some (f, _) => pure f
    | none => pure (.bi "object.__new__")
  let obj ← match newF with
    | .bi "object.__new__" => alloc (.inst cls #[])
    | .bi "BaseException.__new__" => alloc (.inst cls #[("args", .tuple args)])
    | .bi "type.__new__" => typeNew d cls args kw
    | .ref fa => do
      match ← load fa with
      | .staticm g => callV d g (#[cls] ++ args) kw
      | _ => callV d newF (#[cls] ++ args) kw
    | f => callV d f (#[cls] ++ args) kw
  if !(← isInst obj cls) then return obj
  match ← lookupMro (← mroOf (← typeOf obj)) "__init__" with
  | some (.bi "object.__init__", _) =>
    if (!args.isEmpty || !kw.isEmpty) && (newF matches .bi "object.__new__") then
      unsup "object() given arguments (message varies by version)"
  | some (.bi "BaseException.__init__", _) =>
    if !kw.isEmpty then throwPy "TypeError" s!"{← className cls}() takes no keyword arguments"
    setArgs obj
  | some (.bi "type.__init__", _) => pure ()
  | some (f, owner) =>
    let r ← callV d (← bindFound d f obj owner) args kw
    if !(r matches .none) then throwPy "TypeError" s!"__init__() should return None, not '{← typeName r}'"
  | none => pure ()
  return obj
where
  setArgs (obj : Val) : HeapM Unit := do
    if let .ref a := obj then
      if let .inst c at' ← load a then store a (.inst c (setStr at' "args" (.tuple args)))

/-! ## dataclasses -/

def dataclassApply (d : Dispatch) (cls : Val) (kw : Array (String × Val)) : PY Val := do
  let some ci ← classInfo cls | throwPy "TypeError" "dataclass() should be called on a class"
  let flag := fun (k : String) (dflt : Bool) => do
    match lookupStr kw k with
    | none => pure dflt
    | some v => truthy d v
  let init ← flag "init" true
  let repr ← flag "repr" true
  let eq ← flag "eq" true
  let frozen ← flag "frozen" false
  for k in ["order", "unsafe_hash", "match_args", "kw_only", "slots"] do
    if let some v := lookupStr kw k then
      let dflt := k == "match_args"
      if (← truthy d v) != dflt then unsup s!"dataclass({k}=...)"
  -- Fields of dataclass bases (reverse MRO), then this class's annotations.
  let mut fields : Array String := #[]
  for b in (ci.mro.extract 1 ci.mro.size).reverse do
    if let some bi ← classInfo b then
      if let some dc := bi.dc then
        for f in dc.fields do if !fields.contains f then fields := fields.push f
  for f in ci.annotations do if !fields.contains f then fields := fields.push f
  let own := ci.ns
  let hasOwn := fun (k : String) => (lookupStr own k).isSome
  let classHash := lookupStr own "__hash__"
  let mut ns := own
  if init then
    if !hasOwn "__init__" then ns := setStr ns "__init__" (← alloc (.partialBi "dataclass.__init__" #[cls] #[]))
  if repr then
    if !hasOwn "__repr__" then ns := setStr ns "__repr__" (.bi "dataclass.__repr__")
  if eq then
    if !hasOwn "__eq__" then ns := setStr ns "__eq__" (.bi "dataclass.__eq__")
  if frozen then
    if hasOwn "__setattr__" || hasOwn "__delattr__" then
      throwPy "TypeError" s!"Cannot overwrite attribute __setattr__ in class {ci.name}"
    ns := setStr ns "__setattr__" (← alloc (.partialBi "dataclass.frozen_setattr" #[cls] #[]))
    ns := setStr ns "__delattr__" (← alloc (.partialBi "dataclass.frozen_delattr" #[cls] #[]))
  -- `__hash__`, per dataclasses' table (unsafe_hash=False).
  let explicit := match classHash with
    | none => false
    | some .none => !hasOwn "__eq__"
    | some _ => true
  if eq && !explicit then
    if frozen then ns := setStr ns "__hash__" (.bi "dataclass.__hash__")
    else ns := setStr ns "__hash__" .none
  ns := setStr ns "__match_args__" (.tuple (fields.map Val.str))
  ns := setStr ns "__dataclass_fields__" (.ext "dataclasses:__dataclass_fields__")
  ns := setStr ns "__dataclass_params__" (.ext "dataclasses:__dataclass_params__")
  match cls with
  | .ref a => store a (.cls { ci with ns, dc := some { fields, frozen, eq } })
  | _ => pure ()
  return cls

def dcFields (cls : Val) : HeapM (Array String) := do
  match ← classInfo cls with
  | some { dc := some dc, .. } => return dc.fields
  | _ => unsup "dataclass fields"

/-! ## String-like methods shared by `str`, `bytes` and `bytearray` -/

/-- A method of `str` (`isStr`) or `bytes`/`bytearray` on code points; `mk` builds a result of
the receiver's type. -/
def textMethod (d : Dispatch) (isStr : Bool) (self : Array Nat) (mk : Array Nat → PY Val)
    (name : String) (args : Array Val) (kw : Array (String × Val)) : PY Val := do
  let argText := fun (v : Val) => do
    if isStr then
      match v with
      | .str s => pure (s.toList.toArray.map (·.toNat))
      | _ => throwPy "TypeError" s!"must be str, not {← typeName v}"
    else pure ((← bytesArg v).map (·.toNat))
  let isWs := fun (c : Nat) => if isStr then isSpaceC (Char.ofNat c) else isAsciiSpaceB c
  let needAscii := fun (x : PY Val) => do
    if isStr && self.any (· ≥ 128) then unsup s!"str.{name} on non-ASCII text"
    x
  match name with
  | "lower" => needAscii (mk (self.map fun c => (lowerB c.toUInt8).toNat))
  | "upper" => needAscii (mk (self.map fun c => (upperB c.toUInt8).toNat))
  | "title" => needAscii (mk ((titleB (self.map (·.toUInt8))).map (·.toNat)))
  | "strip" | "lstrip" | "rstrip" =>
    let left := name != "rstrip"
    let right := name != "lstrip"
    match argOr args kw 0 "chars" .none with
    | .none => mk (stripBy (fun c => !isWs c) self left right)
    | v => let cs ← argText v; mk (stripBy (fun c => !cs.contains c) self left right)
  | "split" | "rsplit" =>
    let sep := argOr args kw 0 "sep" .none
    let maxsplit ← intArg (argOr args kw 1 "maxsplit" (.int (-1)))
    if name == "rsplit" && maxsplit ≥ 0 then unsup "rsplit with maxsplit"
    let parts ← match sep with
      | .none => pure (splitWs isWs self maxsplit)
      | v =>
        let s ← argText v
        if s.isEmpty then throwPy "ValueError" "empty separator"
        pure (splitSep self s maxsplit)
    newList (← parts.mapM mk)
  | "join" =>
    let items ← iterAll d (← argN args 0 "join")
    let mut out : Array Nat := #[]
    for i in [0:items.size] do
      if i > 0 then out := out ++ self
      let it := items[i]!
      if isStr then
        match it with
        | .str s => out := out ++ s.toList.toArray.map (·.toNat)
        | _ => throwPy "TypeError" s!"sequence item {i}: expected str instance, {← typeName it} found"
      else
        match ← bytesOf? it with
        | some b => out := out ++ b.map (·.toNat)
        | none => throwPy "TypeError" s!"sequence item {i}: expected a bytes-like object, {← typeName it} found"
    mk out
  | "startswith" | "endswith" =>
    let (s, e) ← bounds self.size (argOr args kw 1 "start" .none) (argOr args kw 2 "end" .none)
    let test := fun (p : Array Nat) =>
      if s > self.size || (e < s) then (p.isEmpty && s ≤ self.size)
      else
        let seg := self.extract s e
        if name == "startswith" then isPrefixAt seg p 0
        else p.size ≤ seg.size && isPrefixAt seg p (seg.size - p.size)
    match ← argN args 0 name with
    | .tuple ps =>
      for p in ps do if test (← argText p) then return .bool true
      return .bool false
    | p =>
      if isStr && !(p matches .str _) then
        throwPy "TypeError" s!"{name} first arg must be str or a tuple of str, not {← typeName p}"
      let pv ← argText p
      return .bool (test pv)
  | "find" | "rfind" | "index" | "rindex" | "count" =>
    let subv ← argN args 0 name
    let sub ← match asInt? subv with
      | some i => if isStr then argText subv else if 0 ≤ i && i < 256 then pure #[i.toNat] else throwPy "ValueError" "byte must be in range(0, 256)"
      | none => argText subv
    let (s, e) ← bounds self.size (args[1]?.getD .none) (args[2]?.getD .none)
    if name == "count" then
      if s > e then return .int 0
      return .int (countSub (self.extract s e) sub)
    let r := if name.startsWith "r" then rfindSub self sub s e else findSub self sub s e
    match r with
    | some i => return .int i
    | none =>
      if name.endsWith "index" then throwPy "ValueError" (if isStr then "substring not found" else "subsection not found")
      return .int (-1)
  | "replace" =>
    let old ← argText (← argN args 0 "replace")
    let new ← argText (← argN args 1 "replace")
    let count ← intArg (argOr args kw 2 "count" (.int (-1)))
    mk (replaceSub self old new count)
  | "partition" | "rpartition" =>
    let sep ← argText (← argN args 0 name)
    if sep.isEmpty then throwPy "ValueError" "empty separator"
    let r := if name == "partition" then findSub self sep 0 self.size else rfindSub self sep 0 self.size
    match r with
    | some i => return .tuple #[← mk (self.extract 0 i), ← mk sep, ← mk (self.extract (i + sep.size) self.size)]
    | none =>
      if name == "partition" then return .tuple #[← mk self, ← mk #[], ← mk #[]]
      return .tuple #[← mk #[], ← mk #[], ← mk self]
  | "removeprefix" =>
    let p ← argText (← argN args 0 name)
    mk (if isPrefixAt self p 0 then self.extract p.size self.size else self)
  | "removesuffix" =>
    let p ← argText (← argN args 0 name)
    mk (if !p.isEmpty && p.size ≤ self.size && isPrefixAt self p (self.size - p.size) then self.extract 0 (self.size - p.size) else self)
  | "isdigit" => needAscii (pure (Val.bool (!self.isEmpty && self.all isDigitB)))
  | "isalpha" => needAscii (pure (Val.bool (!self.isEmpty && self.all fun c => isLowerB c || isUpperB c)))
  | "isalnum" => needAscii (pure (Val.bool (!self.isEmpty && self.all fun c => isLowerB c || isUpperB c || isDigitB c)))
  | "isspace" => pure (Val.bool (!self.isEmpty && self.all isWs))
  | "islower" => needAscii (pure (Val.bool (self.any isLowerB && !self.any isUpperB)))
  | "isupper" => needAscii (pure (Val.bool (self.any isUpperB && !self.any isLowerB)))
  | "isascii" => pure (Val.bool (self.all (· < 128)))
  | "zfill" =>
    let w ← intArg (← argN args 0 "zfill")
    if w.toNat ≤ self.size then mk self else
    let k := w.toNat - self.size
    if !self.isEmpty && (self[0]! == 43 || self[0]! == 45) then
      mk (#[self[0]!] ++ Array.replicate k 48 ++ self.extract 1 self.size)
    else mk (Array.replicate k 48 ++ self)
  | _ => unsup s!"{if isStr then "str" else "bytes"}.{name}"

/-! ## The table -/

def isExcClass (n : String) : Bool := (biMro n).any (·.contains "BaseException")

def listOf (v : Val) : HeapM (Ref × Array Val) := do
  match v with
  | .ref a => match ← load a with
    | .list xs => return (a, xs)
    | _ => unsup "list method on a non-list"
  | _ => unsup "list method on a non-list"

def runBuiltin (d : Dispatch) (name : String) (args : Array Val) (kw : Array (String × Val)) : PY Val := do
  let a0 := fun (_ : Unit) => argN args 0 name
  let a1 := fun (_ : Unit) => argN args 1 name
  -- methods of built-in value types: "<type>.<method>"
  match name.splitOn "." with
  | ["str", m] =>
    match ← a0 () with
    | .str s =>
      let self := s.toList.toArray.map (·.toNat)
      let mkS := fun (cs : Array Nat) => pure (Val.str (String.ofList (cs.toList.map Char.ofNat)))
      match m with
      | "encode" =>
        let enc ← strOf (argOr (args.extract 1 args.size) kw 0 "encoding" (.str "utf-8")) "encoding"
        let errs ← strOf (argOr (args.extract 1 args.size) kw 1 "errors" (.str "strict")) "errors"
        return .bytes (← encodeStr s enc errs)
      | "format" => return .str (← strFormat d s (args.extract 1 args.size) kw)
      | "splitlines" => unsup "str.splitlines"
      | _ => textMethod d true self mkS m (args.extract 1 args.size) kw
    | v => throwPy "TypeError" s!"descriptor '{m}' for 'str' objects doesn't apply to a '{← typeName v}' object"
  | ["bytes", m] | ["bytearray", m] =>
    let selfv ← a0 ()
    let some b ← bytesOf? selfv | unsup "bytes method on a non-bytes"
    let isBa ← match selfv with
      | .ref r => do pure ((← load r) matches .bytearray _)
      | _ => pure false
    let rest := args.extract 1 args.size
    let mkB := fun (xs : Array Nat) => do
      let bs := xs.map (·.toUInt8)
      if isBa then alloc (.bytearray bs) else pure (.bytes bs)
    match m with
    | "decode" =>
      let enc ← strOf (argOr rest kw 0 "encoding" (.str "utf-8")) "encoding"
      let errs ← strOf (argOr rest kw 1 "errors" (.str "strict")) "errors"
      return .str (← decodeBytes b enc errs)
    | "hex" => return .str (String.join (b.toList.map fun u => hex2 u.toNat))
    | "append" | "extend" | "pop" | "clear" | "copy" | "insert" =>
      let .ref r := selfv | unsup "bytearray"
      match m with
      | "append" => store r (.bytearray (b.push (← byteOf (← argN rest 0 m)))); return .none
      | "extend" =>
        let add ← match ← bytesOf? (← argN rest 0 m) with
          | some y => pure y
          | none => (← iterAll d (← argN rest 0 m)).mapM (fun v => (byteOf v : PY UInt8))
        match ← load r with
        | .bytearray b' => store r (.bytearray (b' ++ add))
        | _ => pure ()
        return .none
      | "pop" =>
        if b.isEmpty then throwPy "IndexError" "pop from empty bytearray"
        let i ← intArg (argOr rest kw 0 "index" (.int (-1)))
        match normIndex i b.size with
        | some j => store r (.bytearray (b.eraseIdx! j)); return .int b[j]!.toNat
        | none => throwPy "IndexError" "pop index out of range"
      | "clear" => store r (.bytearray #[]); return .none
      | "copy" => alloc (.bytearray b)
      | _ => unsup "bytearray.insert"
    | _ => textMethod d false (b.map (·.toNat)) mkB m rest kw
  | ["list", m] =>
    let selfv ← a0 ()
    let (r, xs) ← listOf selfv
    let rest := args.extract 1 args.size
    match m with
    | "append" => store r (.list (xs.push (← argN rest 0 m))); return .none
    | "extend" =>
      let add ← iterAll d (← argN rest 0 m)
      let (_, xs') ← listOf selfv
      store r (.list (xs' ++ add)); return .none
    | "pop" =>
      if xs.isEmpty then throwPy "IndexError" "pop from empty list"
      let i ← intArg (argOr rest kw 0 "index" (.int (-1)))
      match normIndex i xs.size with
      | some j => store r (.list (xs.eraseIdx! j)); return xs[j]!
      | none => throwPy "IndexError" "pop index out of range"
    | "insert" =>
      let i ← intArg (← argN rest 0 m)
      let n : Int := xs.size
      let j := (if i < 0 then max 0 (i + n) else min i n).toNat
      store r (.list (xs.insertIdx! j (← argN rest 1 m))); return .none
    | "remove" =>
      let x ← argN rest 0 m
      for i in [0:xs.size] do
        if ← elemEq d xs[i]! x then
          let (_, xs') ← listOf selfv
          store r (.list (xs'.eraseIdx! i)); return .none
      throwPy "ValueError" "list.remove(x): x not in list"
    | "index" =>
      let x ← argN rest 0 m
      for i in [0:xs.size] do
        if ← elemEq d xs[i]! x then return .int i
      throwPy "ValueError" s!"{← reprV d x} is not in list"
    | "count" =>
      let x ← argN rest 0 m
      let mut n := 0
      for y in xs do if ← elemEq d y x then n := n + 1
      return .int n
    | "reverse" => store r (.list xs.reverse); return .none
    | "copy" => newList xs
    | "clear" => store r (.list #[]); return .none
    | "sort" =>
      let key := kwOr kw "key" .none
      let rev ← truthy d (kwOr kw "reverse" (.bool false))
      store r (.list #[])
      let sorted ← sortVals d xs key rev
      let (_, now) ← listOf selfv
      if !now.isEmpty then throwPy "ValueError" "list modified during sort"
      store r (.list sorted); return .none
    | _ => unsup s!"list.{m}"
  | ["tuple", m] =>
    let .tuple xs ← a0 () | unsup "tuple method"
    let x ← a1 ()
    match m with
    | "index" =>
      for i in [0:xs.size] do if ← elemEq d xs[i]! x then return .int i
      throwPy "ValueError" "tuple.index(x): x not in tuple"
    | "count" =>
      let mut n := 0
      for y in xs do if ← elemEq d y x then n := n + 1
      return .int n
    | _ => unsup s!"tuple.{m}"
  | ["dict", m] =>
    let selfv ← a0 ()
    let .ref r := selfv | unsup "dict method"
    let (es, ver) ← loadDict r
    let rest := args.extract 1 args.size
    match m with
    | "get" => return (← dictGet? selfv (← argN rest 0 m)).getD (rest[1]?.getD .none)
    | "keys" => alloc (.dview r 0)
    | "values" => alloc (.dview r 1)
    | "items" => alloc (.dview r 2)
    | "pop" =>
      let k ← argN rest 0 m
      match ← dictGet? selfv k with
      | some v => discard <| dictDel selfv k; return v
      | none => match rest[1]? with
        | some dflt => return dflt
        | none => keyErr k
    | "setdefault" =>
      let k ← argN rest 0 m
      match ← dictGet? selfv k with
      | some v => return v
      | none => let v := rest[1]?.getD .none; dictSet selfv k v; return v
    | "update" =>
      if let some other := rest[0]? then
        match other with
        | .ref o =>
          match ← load o with
          | .dict oes _ => for (k, v) in oes do dictSet selfv k v
          | _ =>
            for kv in ← iterAll d other do
              let pair ← iterAll d kv
              if pair.size != 2 then throwPy "ValueError" s!"dictionary update sequence element #0 has length {pair.size}; 2 is required"
              dictSet selfv pair[0]! pair[1]!
        | _ =>
          for kv in ← iterAll d other do
            let pair ← iterAll d kv
            if pair.size != 2 then throwPy "ValueError" s!"dictionary update sequence element #0 has length {pair.size}; 2 is required"
            dictSet selfv pair[0]! pair[1]!
      for (k, v) in kw do dictSet selfv (.str k) v
      return .none
    | "copy" => alloc (.dict es 0)
    | "clear" => store r (.dict #[] (ver + 1)); return .none
    | "popitem" =>
      if es.isEmpty then throwPy "KeyError" "popitem(): dictionary is empty"
      let (k, v) := es.back!
      store r (.dict es.pop (ver + 1)); return .tuple #[k, v]
    | _ => unsup s!"dict.{m}"
  | ["set", m] | ["frozenset", m] =>
    let selfv ← a0 ()
    let .ref r := selfv | unsup "set method"
    let (es, ver, fr) ← match ← load r with
      | .set es ver fr => pure (es, ver, fr)
      | _ => unsup "set method"
    let rest := args.extract 1 args.size
    let others := fun (_ : Unit) => rest.mapM fun o => iterAll d o
    match m with
    | "add" => setAdd selfv (← argN rest 0 m); return .none
    | "discard" | "remove" =>
      let x ← argN rest 0 m
      checkKey x
      match ← findElem es x with
      | some i => store r (.set (es.eraseIdx! i) (ver + 1) fr); return .none
      | none => if m == "remove" then keyErr x else return .none
    | "pop" =>
      if es.isEmpty then throwPy "KeyError" "pop from an empty set"
      if es.size > 1 then unsup "set.pop of several elements (hash order)"
      store r (.set #[] (ver + 1) fr); return es[0]!
    | "update" =>
      for o in ← others () do for x in o do setAdd selfv x
      return .none
    | "union" =>
      let n ← newSet es fr
      for o in ← others () do for x in o do setAdd n x
      return n
    | "intersection" | "difference" =>
      let mut cur := es
      for o in ← others () do
        let os ← newSet o
        let oes ← match os with | .ref oa => (do match ← load oa with | .set e _ _ => pure e | _ => pure #[]) | _ => pure #[]
        let mut keep := #[]
        for x in cur do
          let inO := (← findElem oes x).isSome
          if (m == "intersection") == inO then keep := keep.push x
        cur := keep
      alloc (.set cur 0 fr)
    | "issubset" | "issuperset" | "isdisjoint" =>
      let o ← newSet (← iterAll d (← argN rest 0 m))
      let oes ← match o with | .ref oa => (do match ← load oa with | .set e _ _ => pure e | _ => pure #[]) | _ => pure #[]
      match m with
      | "issubset" =>
        for x in es do if (← findElem oes x).isNone then return .bool false
        return .bool true
      | "issuperset" =>
        for x in oes do if (← findElem es x).isNone then return .bool false
        return .bool true
      | _ =>
        for x in es do if (← findElem oes x).isSome then return .bool false
        return .bool true
    | "copy" => alloc (.set es 0 fr)
    | "clear" => store r (.set #[] (ver + 1) fr); return .none
    | _ => unsup s!"set.{m}"
  | ["int", "bit_length"] | ["bool", "bit_length"] =>
    let i ← intArg (← a0 ())
    return .int (Nat.log2 i.natAbs + (if i == 0 then 0 else 1))
  | ["property", m] =>
    let .ref r ← a0 () | unsup "property"
    let .prop g s dl ← load r | unsup "property"
    let f ← a1 ()
    match m with
    | "setter" => alloc (.prop g f dl)
    | "getter" => alloc (.prop f s dl)
    | "deleter" => alloc (.prop g s f)
    | _ => unsup s!"property.{m}"
  | ["generator", "__next__"] | ["iterator", "__next__"] =>
    match ← nextV d (← a0 ()) with
    | some v => return v
    | none => throw (.raise (← newExc "StopIteration" #[]))
  | ["generator", "__iter__"] | ["iterator", "__iter__"] => a0 ()
  | _ =>
  match name with
  | "call" => callV d (← a0 ()) (args.extract 1 args.size) kw
  | "call.__call__" =>
    let f ← a0 ()
    match ← lookupMro (← mroOf (← typeOf f)) "__call__" with
    | some (g, owner) => callV d (← bindFound d g f owner) (args.extract 1 args.size) kw
    | none => throwPy "TypeError" s!"'{← typeName f}' object is not callable"
  | "next?" =>
    match ← nextV d (← a0 ()) with
    | some v => return .tuple #[v]
    | none => return .tuple #[]
  | "==" | "!=" | "<" | "<=" | ">" | ">=" => richCmp d name (← a0 ()) (← a1 ())
  | "repr" => return .str (← reprV d (← a0 ()))
  | "str" =>
    if args.size ≤ 1 && kw.isEmpty then
      match args[0]? with
      | none => return .str ""
      | some v => return .str (← strV d v)
    let b ← bytesArg (← a0 ())
    let enc ← strOf (argOr args kw 1 "encoding" (.str "utf-8")) "encoding"
    let errs ← strOf (argOr args kw 2 "errors" (.str "strict")) "errors"
    return .str (← decodeBytes b enc errs)
  | "type.__call__" => instantiate d (← a0 ()) (args.extract 1 args.size) kw
  | "len" => return .int (← lenV d (← a0 ()))
  | "isinstance" | "issubclass" =>
    let x ← a0 ()
    let spec ← a1 ()
    let check := fun (c : Val) => do
      if !(← isClass c) then
        throwPy "TypeError" s!"{name}() arg 2 must be a type, a tuple of types, or a union"
      if (← classInfo c).any (fun ci => (lookupStr ci.ns "__instancecheck__").isSome || (lookupStr ci.ns "__subclasscheck__").isSome) then
        unsup "__instancecheck__"
      if name == "isinstance" then isInst x c else
        if !(← isClass x) then throwPy "TypeError" "issubclass() arg 1 must be a class"
        isSubclass x c
    match spec with
    | .tuple cs =>
      for c in cs do if ← check c then return .bool true
      return .bool false
    | c => return .bool (← check c)
  | "type" =>
    if args.size == 1 && kw.isEmpty then typeOf (← a0 ())
    else if args.size == 3 then typeNew d (.bi "type") args kw
    else throwPy "TypeError" "type() takes 1 or 3 arguments"
  | "bytes" => return .bytes (← bytesCtor d args kw)
  | "bytearray" => alloc (.bytearray (← bytesCtor d args kw))
  | "int" => intCtor d args kw
  | "bool" => return .bool (← truthy d (args[0]?.getD (.bool false)))
  | "float" =>
    match args[0]? with
    | none => return .float 0
    | some (Val.float f) => return .float f
    | some v => match asInt? v with
      | some i => return .float (← intToFloat i)
      | none => unsup s!"float() of a {← typeName v}"
  | "list" => match args[0]? with
    | none => newList #[]
    | some v => newList (← iterAll d v)
  | "tuple" => match args[0]? with
    | none => return .tuple #[]
    | some v => return .tuple (← iterAll d v)
  | "set" | "frozenset" => match args[0]? with
    | none => newSet #[] (name == "frozenset")
    | some v => newSet (← iterAll d v) (name == "frozenset")
  | "dict" =>
    let r ← alloc (.dict #[] 0)
    discard <| runBuiltinDictUpdate r
    return r
  | "iter" => iterV d (← a0 ())
  | "next" =>
    match ← nextV d (← a0 ()) with
    | some v => return v
    | none => match args[1]? with
      | some dflt => return dflt
      | none => throw (.raise (← newExc "StopIteration" #[]))
  | "getattr" | "hasattr" =>
    let o ← a0 ()
    let n ← strOf (← a1 ()) "attribute name"
    let dflt := if name == "hasattr" then some (.bool false) else args[2]?
    match dflt with
    | none => getAttr d o n
    | some dv =>
      let r ← tryCatch (do pure (Except.ok (← getAttr d o n) : Except Val Val))
        (fun e => match e with | .raise x => pure (.error x) | o => throw o)
      match r with
      | .ok v => return if name == "hasattr" then .bool true else v
      | .error x =>
        if ← isInst x (.bi "AttributeError") then return dv
        throw (.raise x)
  | "setattr" => setAttr d (← a0 ()) (← strOf (← a1 ()) "attribute name") (← argN args 2 name); return .none
  | "delattr" => delAttr d (← a0 ()) (← strOf (← a1 ()) "attribute name"); return .none
  | "min" | "max" =>
    let items ← if args.size == 1 then iterAll d args[0]! else pure args
    let key := kwOr kw "key" .none
    if items.isEmpty then
      match lookupStr kw "default" with
      | some dv => return dv
      | none => throwPy "ValueError" s!"{name}() arg is an empty sequence"
    let mut best := items[0]!
    let mut bestK ← if key matches .none then pure best else callV d key #[best]
    for x in items.extract 1 items.size do
      let k ← if key matches .none then pure x else callV d key #[x]
      if ← truthy d (← richCmp d (if name == "min" then "<" else ">") k bestK) then
        best := x; bestK := k
    return best
  | "sorted" =>
    let xs ← iterAll d (← a0 ())
    newList (← sortVals d xs (kwOr kw "key" .none) (← truthy d (kwOr kw "reverse" (.bool false))))
  | "any" | "all" =>
    let it ← iterV d (← a0 ())
    for _ in [0:loopBound] do
      match ← nextV d it with
      | some x =>
        let t ← truthy d x
        if name == "any" && t then return .bool true
        if name == "all" && !t then return .bool false
      | none => return .bool (name == "all")
    throw .fuel
  | "enumerate" =>
    let start ← intArg (argOr args kw 1 "start" (.int 0))
    alloc (.iter (.enumerate (← iterV d (← a0 ())) start))
  | "zip" =>
    if !kw.isEmpty then unsup "zip(strict=...)"
    alloc (.iter (.zip (← args.mapM (iterV d))))
  | "range" =>
    let ints ← args.mapM fun v => intArg v
    match ints with
    | #[e] => alloc (.range 0 e 1)
    | #[s, e] => alloc (.range s e 1)
    | #[s, e, st] => if st == 0 then throwPy "ValueError" "range() arg 3 must not be zero" else alloc (.range s e st)
    | _ => unsup "range() arity"
  | "sum" =>
    let mut acc := argOr args kw 1 "start" (.int 0)
    for x in ← iterAll d (← a0 ()) do acc ← binop d "+" acc x
    return acc
  | "abs" =>
    let x ← a0 ()
    match asInt? x, x with
    | some i, _ => return .int i.natAbs
    | none, Val.float f => return .float f.abs
    | _, _ => match ← callSpecial d x "__abs__" #[] with
      | some r => return r
      | none => throwPy "TypeError" s!"bad operand type for abs(): '{← typeName x}'"
  | "callable" =>
    let x ← a0 ()
    match x with
    | .bi n => return .bool (n != "NotImplemented" && n != "Ellipsis")
    | .ref r => match ← load r with
      | .func .. | .bound .. | .cls _ | .partialBi .. => return .bool true
      | .inst .. => return .bool (← lookupType x "__call__").isSome
      | _ => return .bool false
    | .ext _ => unsup "callable() of an import"
    | _ => return .bool false
  | "reversed" =>
    let x ← a0 ()
    match x with
    | .tuple xs => alloc (.iter (.vals xs.reverse 0))
    | .str s => alloc (.iter (.vals ((chars s).reverse.map (fun c => Val.str c.toString)) 0))
    | .bytes b => alloc (.iter (.vals (b.reverse.map (fun u => Val.int u.toNat)) 0))
    | _ => unsup s!"reversed() of a {← typeName x}"
  | "chr" =>
    let i ← intArg (← a0 ())
    if i < 0 || i > 0x10ffff then throwPy "ValueError" "chr() arg not in range(0x110000)"
    if 0xd800 ≤ i && i < 0xe000 then unsup "a lone surrogate"
    return .str (Char.ofNat i.toNat).toString
  | "ord" =>
    let x ← a0 ()
    match x with
    | .str s =>
      if s.length == 1 then return .int s.toList.head!.toNat
      throwPy "TypeError" s!"ord() expected a character, but string of length {s.length} found"
    | _ => match ← bytesOf? x with
      | some b =>
        if b.size == 1 then return .int b[0]!.toNat
        throwPy "TypeError" s!"ord() expected a character, but string of length {b.size} found"
      | none => throwPy "TypeError" s!"ord() expected string of length 1, but {← typeName x} found"
  | "format" => return .str (← formatV d (← a0 ()) (← strOf (args[1]?.getD (.str "")) "format spec"))
  | "divmod" =>
    match asInt? (← a0 ()), asInt? (← a1 ()) with
    | some x, some y =>
      if y == 0 then throwPy "ZeroDivisionError" "integer division or modulo by zero"
      return .tuple #[.int (Int.fdiv x y), .int (Int.fmod x y)]
    | _, _ => unsup "divmod of non-ints"
  | "object" =>
    if !args.isEmpty || !kw.isEmpty then throwPy "TypeError" "object() takes no arguments"
    alloc (.inst (.bi "object") #[])
  | "super" =>
    match args with
    | #[c, o] => superOf c o
    | _ => unsup "super() outside a method"
  | "property" =>
    alloc (.prop (argOr args kw 0 "fget" .none) (argOr args kw 1 "fset" .none) (argOr args kw 2 "fdel" .none))
  | "staticmethod" => alloc (.staticm (← a0 ()))
  | "classmethod" => alloc (.classm (← a0 ()))
  | "slice" =>
    match args with
    | #[hi] => newSlice .none hi .none
    | #[lo, hi] => newSlice lo hi .none
    | #[lo, hi, st] => newSlice lo hi st
    | _ => unsup "slice() arity"
  -- slots of built-in classes
  | "object.__init__" => return .none
  | "object.__init_subclass__" => return .none
  | "object.__new__" =>
    let c ← a0 ()
    if (← classInfo c).isNone && !(c matches .bi "object") then unsup "object.__new__ of a built-in"
    alloc (.inst c #[])
  | "object.__setattr__" => genericSetAttr d (← a0 ()) (← strOf (← a1 ()) "attribute name") (← argN args 2 name); return .none
  | "object.__delattr__" => unsup "object.__delattr__"
  | "object.__eq__" => return if ← isSame (← a0 ()) (← a1 ()) then .bool true else notImpl
  | "object.__ne__" =>
    let r ← richCmp d "==" (← a0 ()) (← a1 ())
    return .bool !(← truthy d r)
  | "object.__str__" => return .str (← reprV d (← a0 ()))
  | "object.__repr__" => unsup "default repr (shows an address)"
  | "object.__hash__" | "dataclass.__hash__" => unsup "hash values"
  | "object.__getattribute__" => unsup "object.__getattribute__"
  | "BaseException.__init__" =>
    let self ← a0 ()
    if !kw.isEmpty then throwPy "TypeError" s!"{← typeName self}() takes no keyword arguments"
    if let .ref r := self then
      if let .inst c ats ← load r then store r (.inst c (setStr ats "args" (.tuple (args.extract 1 args.size))))
    return .none
  | "AttributeError.__init__" =>
    -- also takes `name=` and `obj=` (3.10+), which the model does not keep
    if !kw.isEmpty then unsup "AttributeError(name=…, obj=…)"
    d (.builtin "BaseException.__init__") args kw
  | "BaseException.__new__" =>
    let c ← a0 ()
    alloc (.inst c #[("args", .tuple (args.extract 1 args.size))])
  | "BaseException.__str__" => return .str (← excStr d (← a0 ()))
  | "BaseException.__repr__" => return .str (← reprV d (← a0 ()))
  | "KeyError.__str__" => return .str (← strV d (← a0 ()))
  | "UnicodeEncodeError.__str__" =>
    -- CPython's message for one unencodable character (`end == start + 1`)
    match ← getAttr d (← a0 ()) "args" with
    | .tuple #[.str codec, .str obj, .int st, .int en, .str reason] =>
      if en != st + 1 then unsup "UnicodeEncodeError over several characters"
      let c := (chars obj)[st.toNat]!.toNat
      let pad := fun (w : Nat) (h : String) => String.ofList (List.replicate (w - h.length) '0') ++ h
      let esc := if c < 256 then "\\x" ++ hex2 c else if c < 65536 then "\\u" ++ pad 4 (natToHex c) else "\\U" ++ pad 8 (natToHex c)
      return .str s!"'{codec}' codec can't encode character '{esc}' in position {st}: {reason}"
    | _ => unsup "UnicodeEncodeError arguments"
  | "type.__new__" => typeNew d (← a0 ()) (args.extract 1 args.size) kw
  | "type.__init__" => return .none
  | "type.__repr__" => return .str (← reprV d (← a0 ()))
  | "type.__setattr__" => genericSetAttr d (← a0 ()) (← strOf (← a1 ()) "attribute name") (← argN args 2 name); return .none
  | "Sequence.__iter__" => alloc (.iter (.seq (← a0 ()) 0))
  | "Sequence.__contains__" =>
    let self ← a0 ()
    let x ← a1 ()
    let it ← alloc (.iter (.seq self 0))
    for _ in [0:loopBound] do
      match ← nextV d it with
      | some y => if ← elemEq d y x then return .bool true
      | none => return .bool false
    throw .fuel
  | "Sequence.count" =>
    let self ← a0 ()
    let x ← a1 ()
    let it ← alloc (.iter (.seq self 0))
    let mut n := 0
    for _ in [0:loopBound] do
      match ← nextV d it with
      | some y => if ← elemEq d y x then n := n + 1
      | none => return .int n
    throw .fuel
  | "Sequence.index" | "Sequence.__reversed__" => unsup name
  -- dataclasses
  | "dataclasses.dataclass" =>
    match args with
    | #[c] => dataclassApply d c kw
    | #[] => alloc (.partialBi "dataclasses.dataclass" #[] kw)
    | _ => unsup "dataclass() arguments"
  | "dataclass.__eq__" =>
    let self ← a0 ()
    let other ← a1 ()
    let t ← typeOf self
    if !sameClass (← typeOf other) t then return notImpl
    let fs ← dcFields t
    let mine ← fs.mapM (getAttr d self)
    let theirs ← fs.mapM (getAttr d other)
    richCmp d "==" (.tuple mine) (.tuple theirs)
  | "dataclass.__repr__" =>
    let self ← a0 ()
    let t ← typeOf self
    let fs ← dcFields t
    let some ci ← classInfo t | unsup "dataclass repr"
    let mut parts := #[]
    for f in fs do parts := parts.push s!"{f}={← reprV d (← getAttr d self f)}"
    return .str s!"{ci.qualname}({", ".intercalate parts.toList})"
  | "dataclass.frozen_setattr" | "dataclass.frozen_delattr" =>
    let cls ← a0 ()
    let self ← a1 ()
    let n ← strOf (← argN args 2 name) "attribute name"
    let fs ← dcFields cls
    if sameClass (← typeOf self) cls || fs.contains n then
      let rn ← reprV d (.str n)
      let msg := if name == "dataclass.frozen_setattr" then s!"cannot assign to field {rn}" else s!"cannot delete field {rn}"
      throw (.raise (← newExc "dataclasses.FrozenInstanceError" #[.str msg]))
    unsup "frozen dataclass attribute on a subclass"
  | "dataclass.__init__" => unsup "a dataclass-generated __init__"
  -- typing
  | "typing.cast" => a1 ()
  | "typing.overload" => return .bi "typing._overload_dummy"
  | "typing._overload_dummy" => unsup "calling an @overload stub"
  | _ =>
    if name.startsWith "typing." then
      -- TypeVar(...), NewType(...), …: values only annotations use
      alloc (.extObj s!"{name}(...)")
    else if isExcClass name then
      if !kw.isEmpty then throwPy "TypeError" s!"{biShortName name}() takes no keyword arguments"
      alloc (.inst (.bi name) #[("args", .tuple args)])
    else unsup s!"built-in {name}"
where
  runBuiltinDictUpdate (r : Val) : PY Val := do
    if let some src := args[0]? then
      match src with
      | .ref o =>
        match ← load o with
        | .dict es _ => for (k, v) in es do dictSet r k v
        | .dview .. | _ =>
          for kv in ← iterAll d src do
            let pair ← iterAll d kv
            if pair.size != 2 then throwPy "ValueError" s!"dictionary update sequence element #0 has length {pair.size}; 2 is required"
            dictSet r pair[0]! pair[1]!
      | _ =>
        for kv in ← iterAll d src do
          let pair ← iterAll d kv
          if pair.size != 2 then throwPy "ValueError" s!"dictionary update sequence element #0 has length {pair.size}; 2 is required"
          dictSet r pair[0]! pair[1]!
    for (k, v) in kw do dictSet r (.str k) v
    return r

end PyLean
