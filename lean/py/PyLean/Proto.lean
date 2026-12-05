import PyLean.Object
/-!
# Protocols: truth, comparison, keys, items, iteration, arithmetic
-/
namespace PyLean

def notImpl : Val := .bi "NotImplemented"
def isNotImpl : Val → Bool | .bi "NotImplemented" => true | _ => false

def maxExact : Int := 9007199254740992

/-- The integer value of an integral, finite float. -/
def floatInt (f : Float) : Option Int :=
  if f.isNaN || f.isInf || f.floor != f then none
  else if f == 0 then some 0
  else
    let (m, e) := f.abs.frExp
    let mant : Int := (m * 9007199254740992.0).toUInt64.toNat
    let v : Int := if e ≥ 53 then mant * (2 ^ (e - 53).toNat : Nat) else mant / (2 ^ (53 - e).toNat : Nat)
    some (if f < 0 then -v else v)

/-- `float(i)`, exact below 2^53. -/
def intToFloat (i : Int) : HeapM Float :=
  if i.natAbs ≤ maxExact.natAbs then pure (Float.ofInt i)
  else unsup "float of an int above 2^53 (rounding not modelled)"

/-- Numeric value of a bool/int. -/
def asInt? : Val → Option Int
  | .int i => some i
  | .bool b => some (if b then 1 else 0)
  | _ => none

/-! ## Truth -/

def lenOfResult (r : Val) : HeapM Nat := do
  match asInt? r with
  | some i => if i < 0 then throwPy "ValueError" "__len__() should return >= 0" else return i.toNat
  | none => throwPy "TypeError" s!"'{← typeName r}' object cannot be interpreted as an integer"

def rangeLen (s e st : Int) : Nat :=
  if st > 0 then (if e > s then ((e - s + st - 1) / st).toNat else 0)
  else (if s > e then ((s - e + (-st) - 1) / (-st)).toNat else 0)

def truthy (d : Dispatch) (v : Val) : PY Bool := do
  match v with
  | .none => return false
  | .bool b => return b
  | .int i => return i != 0
  | .float f => return !(f == 0)
  | .str s => return !s.isEmpty
  | .bytes b => return !b.isEmpty
  | .tuple xs => return !xs.isEmpty
  | .bi _ => return true
  | .ext n => unsup s!"truth of an import ({n})"
  | .unbound => unsup "truth of an unbound local"
  | .ref a =>
    match ← load a with
    | .list xs => return !xs.isEmpty
    | .dict es _ => return !es.isEmpty
    | .set es _ _ => return !es.isEmpty
    | .bytearray b => return !b.isEmpty
    | .range s e st => return rangeLen s e st != 0
    | .dview da _ =>
      match ← load da with
      | .dict es _ => return !es.isEmpty
      | _ => unsup "dict view"
    | .inst .. =>
      match ← callSpecial d v "__bool__" #[] with
      | some (.bool b) => return b
      | some r => throwPy "TypeError" s!"__bool__ should return bool, returned {← typeName r}"
      | none =>
        match ← callSpecial d v "__len__" #[] with
        | some r => return (← lenOfResult r) != 0
        | none => return true
    | _ => return true

/-! ## Identity -/

/-- `a is b`. Identity of equal immutable values depends on CPython's caches, so outside the
cached cases it is `unsup`. -/
def isSame (a b : Val) : HeapM Bool := do
  match a, b with
  | .none, .none => return true
  | .bool x, .bool y => return x == y
  | .ref x, .ref y => return x == y
  | .bi x, .bi y => return x == y
  | .int x, .int y => if x != y then return false else if -5 ≤ x && x ≤ 256 then return true else unsup "identity of equal ints"
  | .str x, .str y => if x != y then return false else if x.isEmpty then return true else unsup "identity of equal strs"
  | .bytes x, .bytes y => if x != y then return false else if x.size ≤ 1 then return true else unsup "identity of equal bytes"
  | .tuple x, .tuple y => if x.isEmpty && y.isEmpty then return true else unsup "identity of tuples"
  | .float _, .float _ => unsup "identity of floats"
  | .ext _, _ | _, .ext _ => unsup "identity of an import"
  | .unbound, _ | _, .unbound => unsup "identity of an unbound local"
  | _, _ => return false

/-! ## Keys: dict and set membership

The model has no hash values. For the built-in hashable types, equal values hash equal, so a
lookup by equality finds what CPython finds; keys whose class defines `__eq__` or `__hash__`
are outside the model (CPython would call them on a different set of entries). -/

/-- Raise `TypeError` for an unhashable value; `unsup` for user-defined hashing. -/
def checkKey (v : Val) : HeapM Unit := do
  match v with
  | .tuple xs => for x in xs do
      match x with
      | .tuple _ | .ref _ => pure ()  -- checked below
      | _ => pure ()
  | .ref a =>
    match ← load a with
    | .list _ => throwPy "TypeError" "unhashable type: 'list'"
    | .dict .. => throwPy "TypeError" "unhashable type: 'dict'"
    | .set _ _ false => throwPy "TypeError" "unhashable type: 'set'"
    | .bytearray _ => throwPy "TypeError" "unhashable type: 'bytearray'"
    | .inst c _ =>
      match ← lookupMro (← mroOf c) "__hash__" with
      | some (.none, _) => throwPy "TypeError" s!"unhashable type: '{← className c}'"
      | some (_, .ref _) => unsup "a key whose class defines __hash__"
      | _ =>
        match ← lookupMro (← mroOf c) "__eq__" with
        | some (_, .ref _) => unsup "a key whose class defines __eq__"
        | _ => pure ()
    | .cls ci =>
      if (← lookupUser (← mroOf ci.metacls) "__eq__").isSome then
        unsup "a class key whose metaclass defines __eq__"
      if (← lookupUser (← mroOf ci.metacls) "__hash__").isSome then
        unsup "a class key whose metaclass defines __hash__"
    | _ => pure ()
  | .float f => if f.isNaN then unsup "a NaN key (identity-based)"
  | .ext _ => unsup "an import as a key"
  | _ => pure ()

def numEq (a b : Val) : Option Bool :=
  match a, b with
  | .float x, .float y => some (x == y)
  | .float x, y | y, .float x =>
    match asInt? y with
    | some i => some (floatInt x == some i)
    | none => none
  | x, y => match asInt? x, asInt? y with
    | some i, some j => some (i == j)
    | _, _ => none

/-- Key equality (`a is b or a == b` for keys `checkKey` accepted). -/
def keyEq : Nat → Val → Val → HeapM Bool
  | 0, _, _ => unsup "key too deep"
  | n + 1, a, b => do
    if let some r := numEq a b then
      if let .float x := a then if x.isNaN then unsup "a NaN key"
      if let .float x := b then if x.isNaN then unsup "a NaN key"
      return r
    match a, b with
    | .none, .none => return true
    | .str x, .str y => return x == y
    | .bytes x, .bytes y => return x == y
    | .tuple xs, .tuple ys =>
      if xs.size != ys.size then return false
      for i in [0:xs.size] do
        if !(← keyEq n xs[i]! ys[i]!) then return false
      return true
    | .ref x, .ref y =>
      if x == y then return true
      match ← load x, ← load y with
      | .set es1 _ true, .set es2 _ true =>
        if es1.size != es2.size then return false
        for e in es1 do
          let mut found := false
          for f in es2 do
            if ← keyEq n e f then found := true; break
          if !found then return false
        return true
      | _, _ => return false
    | .bi x, .bi y => return x == y
    | .ext _, _ | _, .ext _ => unsup "an import as a key"
    | _, _ => return false

def findKey (es : Array (Val × Val)) (k : Val) : HeapM (Option Nat) := do
  for i in [0:es.size] do
    if ← keyEq 64 es[i]!.1 k then return some i
  return none

def findElem (es : Array Val) (k : Val) : HeapM (Option Nat) := do
  for i in [0:es.size] do
    if ← keyEq 64 es[i]! k then return some i
  return none

def loadDict (a : Ref) : HeapM (Array (Val × Val) × Nat) := do
  match ← load a with
  | .dict es v => return (es, v)
  | _ => unsup "not a dict"

def dictGet? (dv k : Val) : HeapM (Option Val) := do
  checkKey k
  match dv with
  | .ref a =>
    let (es, _) ← loadDict a
    return (← findKey es k).map (es[·]!.2)
  | _ => unsup "not a dict"

def dictSet (dv k v : Val) : HeapM Unit := do
  checkKey k
  match dv with
  | .ref a =>
    let (es, ver) ← loadDict a
    match ← findKey es k with
    | some i => store a (.dict (es.set! i (es[i]!.1, v)) ver)
    | none => store a (.dict (es.push (k, v)) (ver + 1))
  | _ => unsup "not a dict"

def dictDel (dv k : Val) : HeapM Bool := do
  checkKey k
  match dv with
  | .ref a =>
    let (es, ver) ← loadDict a
    match ← findKey es k with
    | some i => store a (.dict (es.eraseIdx! i) (ver + 1)); return true
    | none => return false
  | _ => unsup "not a dict"

def newDict (es : Array (Val × Val)) : HeapM Val := do
  let d ← alloc (.dict #[] 0)
  for (k, v) in es do dictSet d k v
  return d

def setAdd (sv k : Val) : HeapM Unit := do
  checkKey k
  match sv with
  | .ref a =>
    match ← load a with
    | .set es ver fr => if (← findElem es k).isNone then store a (.set (es.push k) (ver + 1) fr)
    | _ => unsup "not a set"
  | _ => unsup "not a set"

def newSet (xs : Array Val) (frozen : Bool := false) : HeapM Val := do
  let s ← alloc (.set #[] 0 frozen)
  for x in xs do setAdd s x
  return s

def newList (xs : Array Val) : HeapM Val := alloc (.list xs)

def keyErr {α} (k : Val) : HeapM α := do throw (.raise (← newExc "KeyError" #[k]))

/-! ## Comparison -/

/-- Element equality inside containers (`x is y or x == y`). -/
def elemEq (d : Dispatch) (x y : Val) : PY Bool := do
  if let .ref a := x then if let .ref b := y then if a == b then return true
  if let .float f := x then if f.isNaN then unsup "NaN inside a container comparison"
  if let .float f := y then if f.isNaN then unsup "NaN inside a container comparison"
  truthy d (← d (.builtin "==") #[x, y] #[])

def lexLt {α} [Ord α] [Inhabited α] (a b : Array α) : Bool := Id.run do
  for i in [0:min a.size b.size] do
    match compare a[i]! b[i]! with
    | .lt => return true
    | .gt => return false
    | .eq => pure ()
  return a.size < b.size

def ordResult (op : String) (o : Ordering) : Bool :=
  match op with
  | "<" => o == .lt | "<=" => o != .gt | ">" => o == .gt | ">=" => o != .lt
  | "==" => o == .eq | _ => o != .eq

def cmpOrd {α} [Ord α] (a b : α) : Ordering := compare a b

def bytesOf? (v : Val) : HeapM (Option Bytes) := do
  match v with
  | .bytes b => return some b
  | .ref a => match ← load a with
    | .bytearray b => return some b
    | _ => return none
  | _ => return none

def seqOf? (v : Val) : HeapM (Option (String × Array Val)) := do
  match v with
  | .tuple xs => return some ("tuple", xs)
  | .ref a => match ← load a with
    | .list xs => return some ("list", xs)
    | _ => return none
  | _ => return none

/-- Whether `v`'s comparison/arithmetic goes through user-defined methods. -/
def isUserObj (v : Val) : HeapM Bool := do
  match v with
  | .ref a => match ← load a with
    | .inst (.ref _) _ => return true
    | .inst .. => return true
    | .cls ci => return !(ci.metacls matches .bi _)
    | _ => return false
  | _ => return false

/-- Rich comparison of two built-in values: `none` is `NotImplemented`. -/
def biCompare (d : Dispatch) (op : String) (a b : Val) : PY (Option Val) := do
  let isEqOp := op == "==" || op == "!="
  let eqRes := fun (eq : Bool) => some (.bool (if op == "==" then eq else !eq))
  -- numbers
  match a, b with
  | .float x, .float y =>
    return some (.bool (match op with
      | "<" => x < y | "<=" => x ≤ y | ">" => x > y | ">=" => x ≥ y | "==" => x == y | _ => !(x == y)))
  | _, _ => pure ()
  let numPair : Option (Val × Val) := match a, b with
    | .float _, y => if (asInt? y).isSome then some (a, b) else none
    | x, .float _ => if (asInt? x).isSome then some (a, b) else none
    | _, _ => none
  if let some _ := numPair then
    -- int vs float, exactly
    let (i, f, flip) : Int × Float × Bool := match a, b with
      | .float x, y => ((asInt? y).getD 0, x, true)
      | x, .float y => ((asInt? x).getD 0, y, false)
      | _, _ => (0, 0, false)
    if f.isNaN then return some (.bool (op == "!="))
    -- compare i with f: ordering of i relative to f
    let o : Ordering :=
      if f.isInf then (if f > 0 then .lt else .gt)
      else match floatInt f with
        | some fi => compare i fi
        | none => match floatInt f.floor with
          | some fl => if i ≤ fl then .lt else .gt
          | none => .eq
    let o := if flip then o.swap else o
    return some (.bool (ordResult op o))
  match asInt? a, asInt? b with
  | some i, some j => return some (.bool (ordResult op (compare i j)))
  | _, _ => pure ()
  match a, b with
  | .none, .none => return if isEqOp then eqRes true else none
  | .str x, .str y => return some (.bool (ordResult op (compare x y)))
  | _, _ => pure ()
  if let some x ← bytesOf? a then
    if let some y ← bytesOf? b then
      return some (.bool (ordResult op (if x == y then .eq else if lexLt x y then .lt else .gt)))
    return none
  if let some (ka, xs) ← seqOf? a then
    match ← seqOf? b with
    | some (kb, ys) =>
      if ka != kb then return none
      if isEqOp && xs.size != ys.size then return eqRes false
      for i in [0:min xs.size ys.size] do
        if !(← elemEq d xs[i]! ys[i]!) then
          if isEqOp then return eqRes false
          return some (← d (.builtin op) #[xs[i]!, ys[i]!] #[])
      return some (.bool (ordResult op (compare xs.size ys.size)))
    | none => return none
  match a, b with
  | .ref x, .ref y =>
    match ← load x, ← load y with
    | .dict e1 _, .dict e2 _ =>
      if !isEqOp then return none
      if e1.size != e2.size then return eqRes false
      for (k, v) in e1 do
        match ← findKey e2 k with
        | none => return eqRes false
        | some j => if !(← elemEq d v e2[j]!.2) then return eqRes false
      return eqRes true
    | .set s1 _ _, .set s2 _ _ =>
      let sub := fun (p q : Array Val) => do
        for e in p do if (← findElem q e).isNone then return false
        return true
      let le ← sub s1 s2
      let ge ← sub s2 s1
      return some (.bool (match op with
        | "==" => le && ge | "!=" => !(le && ge) | "<=" => le | ">=" => ge
        | "<" => le && !ge | _ => ge && !le))
    | _, _ => pure ()
  | _, _ => pure ()
  if isEqOp then
    if let .ext _ := a then unsup "comparing an import"
    if let .ext _ := b then unsup "comparing an import"
    -- Distinct built-in kinds, classes, functions: identity.
    return eqRes (← isSame a b)
  return none

def reflectOp (op : String) : String :=
  match op with | "<" => ">" | ">" => "<" | "<=" => ">=" | ">=" => "<=" | o => o

def cmpDunder (op : String) : String :=
  match op with
  | "<" => "__lt__" | "<=" => "__le__" | ">" => "__gt__" | ">=" => "__ge__" | "==" => "__eq__"
  | _ => "__ne__"

/-- One side of a rich comparison: `a.__op__(b)`, `none` for `NotImplemented`. -/
def cmpSlot (d : Dispatch) (op : String) (a b : Val) : PY (Option Val) := do
  if ← isUserObj a then
    match ← lookupMro (← mroOf (← typeOf a)) (cmpDunder op) with
    | some (f, owner) =>
      match f with
      | .bi "object.__eq__" => return if ← isSame a b then some (.bool true) else none
      | .bi "object.__ne__" =>
        match ← cmpSlot' d a b with
        | some r => return some (.bool !(← truthy d r))
        | none => return none
      | .bi n => do
        let r ← callV d (.bi n) #[a, b]
        return if isNotImpl r then none else some r
      | _ =>
        let r ← callV d (← bindFound d f a owner) #[b]
        return if isNotImpl r then none else some r
    | none => return none
  else biCompare d op a b
where
  /-- `a.__eq__(b)` for `object.__ne__`. -/
  cmpSlot' (d : Dispatch) (a b : Val) : PY (Option Val) := do
    match ← lookupMro (← mroOf (← typeOf a)) "__eq__" with
    | some (.bi "object.__eq__", _) => return if ← isSame a b then some (.bool true) else none
    | some (f, owner) =>
      let r ← callV d (← bindFound d f a owner) #[b]
      return if isNotImpl r then none else some r
    | none => return none

/-- `a op b` for `==`, `!=`, `<`, `<=`, `>`, `>=`. -/
def richCmp (d : Dispatch) (op : String) (a b : Val) : PY Val := do
  let ta ← typeOf a
  let tb ← typeOf b
  let mut reflectedFirst := false
  if !sameClass ta tb then
    if ← isSubclass tb ta then reflectedFirst := true
  if reflectedFirst then
    if let some r ← cmpSlot d (reflectOp op) b a then return r
  if let some r ← cmpSlot d op a b then return r
  if !reflectedFirst then
    if let some r ← cmpSlot d (reflectOp op) b a then return r
  match op with
  | "==" => return .bool (← isSame a b)
  | "!=" => return .bool !(← isSame a b)
  | _ => throwPy "TypeError" s!"'{op}' not supported between instances of '{← className ta}' and '{← className tb}'"

/-! ## Indices and slices -/

def toIndex (v : Val) (what : String) : HeapM Int := do
  match asInt? v with
  | some i => return i
  | none => throwPy "TypeError" s!"{what} indices must be integers or slices, not {← typeName v}"

/-- `slice.indices(len)` and the selected positions. -/
def sliceIdx (len : Nat) (lo hi st : Val) : HeapM (Array Nat) := do
  let step : Int ← match st with
    | .none => pure 1
    | v => match asInt? v with
      | some i => pure i
      | none => throwPy "TypeError" "slice indices must be integers or None or have an __index__ method"
  if step == 0 then throwPy "ValueError" "slice step cannot be zero"
  let n : Int := len
  let conv := fun (v : Val) (dflt : Int) (lower upper : Int) => do
    match v with
    | .none => pure dflt
    | v => match asInt? v with
      | some i =>
        let i := if i < 0 then i + n else i
        pure (if i < lower then lower else if i > upper then upper else i)
      | none => throwPy "TypeError" "slice indices must be integers or None or have an __index__ method"
  let (start, stop) ← if step > 0 then do
      pure (← conv lo 0 0 n, ← conv hi n 0 n)
    else do
      pure (← conv lo (n - 1) (-1) (n - 1), ← conv hi (-1) (-1) (n - 1))
  let mut out := #[]
  let mut i := start
  if step > 0 then
    while i < stop do out := out.push i.toNat; i := i + step
  else
    while i > stop do out := out.push i.toNat; i := i + step
  return out

def isContiguous (idx : Array Nat) : Bool := Id.run do
  for i in [1:idx.size] do if idx[i]! != idx[i-1]! + 1 then return false
  return true

def normIndex (i : Int) (len : Nat) : Option Nat :=
  let j := if i < 0 then i + len else i
  if j < 0 || j ≥ len then none else some j.toNat

def seqGetG {α} [Inhabited α] (xs : Array α) (slice? : Option (Val × Val × Val)) (k : Val)
    (what : String) (mk : Array α → PY Val) (one : α → PY Val) : PY Val := do
  match slice? with
  | some (lo, hi, st) =>
    let idx ← sliceIdx xs.size lo hi st
    mk (idx.map (xs[·]!))
  | none =>
    let i ← toIndex k what
    match normIndex i xs.size with
    | some j => one xs[j]!
    | none => throwPy "IndexError" s!"{what} index out of range"

/-- `v[k]`. -/
def getItem (d : Dispatch) (v k : Val) : PY Val := do
  let slice? : Option (Val × Val × Val) ← match k with
    | .ref a => do match ← load a with
      | .slice lo hi st => pure (some (lo, hi, st))
      | _ => pure none
    | _ => pure none
  let seqGet := fun {α} [Inhabited α] (xs : Array α) (what : String) (mk : Array α → PY Val) (one : α → PY Val) =>
    seqGetG xs slice? k what mk one
  match v with
  | .str s => seqGet s.toList.toArray "string" (fun cs => pure (.str (String.ofList cs.toList))) (fun c => pure (.str c.toString))
  | .bytes b =>
    match slice? with
    | some _ => seqGet b "bytes" (fun xs => pure (.bytes xs)) (fun u => pure (.int u.toNat))
    | none =>
      let i ← toIndex k "byte"
      match normIndex i b.size with
      | some j => return .int b[j]!.toNat
      | none => throwPy "IndexError" "index out of range"
  | .tuple xs => seqGet xs "tuple" (fun ys => pure (.tuple ys)) pure
  | .bi n =>
    if n.startsWith "typing." then return .bi (if n.endsWith "[]" then n else n ++ "[]")
    unsup s!"subscript of built-in {n}"
  | .ext n => unsup s!"subscript of an import ({n})"
  | .ref a =>
    match ← load a with
    | .list xs => seqGet xs "list" (fun ys => newList ys) pure
    | .bytearray b =>
      match slice? with
      | some _ => seqGet b "bytearray" (fun xs => alloc (.bytearray xs)) (fun u => pure (.int u.toNat))
      | none =>
        let i ← toIndex k "bytearray"
        match normIndex i b.size with
        | some j => return .int b[j]!.toNat
        | none => throwPy "IndexError" "bytearray index out of range"
    | .dict .. =>
      match ← dictGet? v k with
      | some x => return x
      | none => keyErr k
    | .range s _ st =>
      match slice? with
      | some _ => unsup "slicing a range"
      | none =>
        let i ← toIndex k "range"
        let n := match ← load a with | .range s e st => rangeLen s e st | _ => 0
        match normIndex i n with
        | some j => return .int (s + st * j)
        | none => throwPy "IndexError" "range object index out of range"
    | .inst .. =>
      match ← callSpecial d v "__getitem__" #[k] with
      | some r => return r
      | none => throwPy "TypeError" s!"'{← typeName v}' object is not subscriptable"
    | .cls _ =>
      match ← getAttr d v "__class_getitem__" with
      | _ => unsup "class subscript"
    | _ => throwPy "TypeError" s!"'{← typeName v}' object is not subscriptable"
  | _ => throwPy "TypeError" s!"'{← typeName v}' object is not subscriptable"

def byteOf (v : Val) : HeapM UInt8 := do
  match asInt? v with
  | some i => if 0 ≤ i && i < 256 then return i.toNat.toUInt8 else throwPy "ValueError" "byte must be in range(0, 256)"
  | none => throwPy "TypeError" s!"'{← typeName v}' object cannot be interpreted as an integer"

/-! ## Iteration -/

def iterSeqLen (src : Val) : HeapM (Option (Nat × (Nat → HeapM Val))) := do
  match src with
  | .tuple xs => return some (xs.size, fun i => pure xs[i]!)
  | .str s => let cs := s.toList.toArray; return some (cs.size, fun i => pure (.str cs[i]!.toString))
  | .bytes b => return some (b.size, fun i => pure (.int b[i]!.toNat))
  | .ref a =>
    match ← load a with
    | .list xs => return some (xs.size, fun i => pure xs[i]!)
    | .bytearray b => return some (b.size, fun i => pure (.int b[i]!.toNat))
    | _ => return none
  | _ => return none

/-- `iter(v)`. -/
def iterV (d : Dispatch) (v : Val) : PY Val := do
  match v with
  | .tuple _ | .str _ | .bytes _ => alloc (.iter (.seq v 0))
  | .ref a =>
    match ← load a with
    | .list _ | .bytearray _ => alloc (.iter (.seq v 0))
    | .dict _ ver => alloc (.iter (.dict a ver 0 0))
    | .set es _ _ =>
      if es.size ≤ 1 then alloc (.iter (.vals es 0))
      else unsup "iteration order of a set (hash order)"
    | .range s e st => alloc (.iter (.range s e st))
    | .dview da mode => let (_, ver) ← loadDict da; alloc (.iter (.dict da ver 0 mode))
    | .iter _ => return v
    | .inst .. =>
      match ← callSpecial d v "__iter__" #[] with
      | some it => return it
      | none =>
        match ← lookupType v "__getitem__" with
        | some _ => alloc (.iter (.seq v 0))
        | none => throwPy "TypeError" s!"'{← typeName v}' object is not iterable"
    | .extObj t => unsup s!"iterating an untranslated object ({t})"
    | _ => throwPy "TypeError" s!"'{← typeName v}' object is not iterable"
  | .ext n => unsup s!"iterating an import ({n})"
  | _ => throwPy "TypeError" s!"'{← typeName v}' object is not iterable"

/-- Run a generator body to its end, collecting what it yields (see `GenSt`). Its reads and
writes of objects that existed before are recorded (see `Heap.watched`), so the eager run agrees
with CPython's lazy one or the run is outside the model. -/
def runGen (d : Dispatch) (m fid : Nat) (cap : Array Val) (defs : Array (Option Val))
    (args : Array Val) (kw : Array (String × Val)) :
    PY (Array Val × Option Val × Array (Ref × Nat) × Array (Ref × Nat)) := do
  let h ← get
  let saveFloor := h.genFloor
  let saveReads := h.genReads
  let saveWrites := h.genWrites
  modify fun h => { h with genFloor := some h.objs.size, genReads := #[], genWrites := #[],
                           yields := h.yields.push #[] }
  let r ← tryCatch (do discard <| d (.user m fid cap defs) args kw; pure (none : Option Abrupt))
    (fun e => pure (some e))
  let h ← get
  let items := h.yields.back!
  let reads := h.genReads
  let writes := h.genWrites
  -- An enclosing eager run makes these accesses too, at a point of its own run that is not
  -- tracked: they count as happening at its end.
  let inf := 1000000000
  let outer := fun (saved : Array (Ref × Nat)) (xs : Array (Ref × Nat)) =>
    match saveFloor with
    | some f => xs.foldl (fun acc (a, _) => if a < f then recordAt acc a inf else acc) saved
    | none => saved
  modify fun h => { h with genFloor := saveFloor, genReads := outer saveReads reads,
                           genWrites := outer saveWrites writes, yields := h.yields.pop }
  match r with
  | none => return (items, none, reads, writes)
  | some (.raise e) =>
    if ← isInst e (.bi "StopIteration") then
      return (items, some (← newExc "RuntimeError" #[.str "generator raised StopIteration"]), reads, writes)
    return (items, some e, reads, writes)
  | some other => throw other

def genYield (v : Val) : HeapM Val := do
  let h ← get
  if h.yields.isEmpty then unsup "yield outside an eager generator run"
  modify fun h => { h with yields := h.yields.modify (h.yields.size - 1) (·.push v) }
  return .none

def unwatch (a : Ref) : HeapM Unit :=
  modify fun h => { h with watched := h.watched.filter (·.1 != a) }

/-- `next(it)`: `none` when exhausted. -/
def nextV (d : Dispatch) (it : Val) : PY (Option Val) := do
  match it with
  | .ref a =>
    match ← load a with
    | .iter st =>
      match st with
      | .seq .none _ => return none
      | .seq src i =>
        match ← iterSeqLen src with
        | some (n, getAt) =>
          if i < n then store a (.iter (.seq src (i + 1))); return some (← getAt i)
          else store a (.iter (.seq .none 0)); return none
        | none =>
          -- The old sequence protocol over `__getitem__`.
          let r ← tryCatch (do pure (Except.ok (← getItem d src (.int i)) : Except Val Val))
            (fun e => match e with
              | .raise x => pure (.error x)
              | o => throw o)
          match r with
          | .ok v => store a (.iter (.seq src (i + 1))); return some v
          | .error x =>
            if ← isInst x (.bi "IndexError") then
              store a (.iter (.seq .none 0)); return none
            -- The old protocol stops on StopIteration; `Sequence.__iter__` (a generator) turns
            -- it into a RuntimeError: which one applies is not tracked.
            if ← isInst x (.bi "StopIteration") then unsup "StopIteration from __getitem__"
            throw (.raise x)
      | .dict da ver i mode =>
        let (es, ver') ← loadDict da
        if ver' != ver then
          throwPy "RuntimeError" "dictionary changed size during iteration"
        if i < es.size then
          store a (.iter (.dict da ver (i + 1) mode))
          let (k, v) := es[i]!
          return some (match mode with | 0 => k | 1 => v | _ => .tuple #[k, v])
        return none
      | .vals xs i =>
        if i < xs.size then store a (.iter (.vals xs (i + 1))); return some xs[i]!
        return none
      | .range cur stop step =>
        if (step > 0 && cur < stop) || (step < 0 && cur > stop) then
          store a (.iter (.range (cur + step) stop step)); return some (.int cur)
        return none
      | .enumerate inner n =>
        match ← d (.builtin "next?") #[inner] #[] with
        | .tuple #[x] => store a (.iter (.enumerate inner (n + 1))); return some (.tuple #[.int n, x])
        | _ => return none
      | .zip inners =>
        let mut out := #[]
        for i in inners do
          match ← d (.builtin "next?") #[i] #[] with
          | .tuple #[x] => out := out.push x
          | _ => return none
        return some (.tuple out)
      | .gen g =>
        match g with
        | .fresh m fid cap defs args kw =>
          store a (.iter (.gen .running))
          let (items, exc, reads, writes) ← runGen d m fid cap defs args kw
          store a (.iter (.gen (.buffered items 0 exc)))
          modify fun h => { h with watched := h.watched.push (a, reads, writes) }
          nextV' a
        | .running => throwPy "ValueError" "generator already executing"
        | .buffered .. => nextV' a
    | .inst .. =>
      let r ← tryCatch (do pure (Except.ok (← callSpecial d it "__next__" #[]) : Except Val (Option Val)))
        (fun e => match e with
          | .raise x => pure (.error x)
          | o => throw o)
      match r with
      | .ok (some v) => return some v
      | .ok none => throwPy "TypeError" s!"'{← typeName it}' object is not an iterator"
      | .error x =>
        if ← isInst x (.bi "StopIteration") then return none
        throw (.raise x)
    | _ => throwPy "TypeError" s!"'{← typeName it}' object is not an iterator"
  | _ => throwPy "TypeError" s!"'{← typeName it}' object is not an iterator"
where
  nextV' (a : Ref) : PY (Option Val) := do
    match ← load a with
    | .iter (.gen (.buffered items i exc)) =>
      if i < items.size then
        store a (.iter (.gen (.buffered items (i + 1) exc))); return some items[i]!
      store a (.iter (.gen (.buffered #[] 0 none)))
      unwatch a
      match exc with
      | some e => throw (.raise e)
      | none => return none
    | _ => unsup "generator state"

/-- All values of an iterable (up to the loop bound). -/
def iterAll (d : Dispatch) (v : Val) : PY (Array Val) := do
  match v with
  | .tuple xs => return xs
  | .ref a =>
    match ← load a with
    | .list xs => return xs
    | _ => go
  | _ => go
where
  go : PY (Array Val) := do
    let it ← iterV d v
    let mut out := #[]
    for _ in [0:10000000] do
      match ← nextV d it with
      | some x => out := out.push x
      | none => return out
    throw .fuel

/-! ## Length and membership -/

def lenV (d : Dispatch) (v : Val) : PY Nat := do
  match v with
  | .str s => return s.length
  | .bytes b => return b.size
  | .tuple xs => return xs.size
  | .ref a =>
    match ← load a with
    | .list xs => return xs.size
    | .dict es _ => return es.size
    | .set es _ _ => return es.size
    | .bytearray b => return b.size
    | .range s e st => return rangeLen s e st
    | .dview da _ => return (← loadDict da).1.size
    | .inst .. =>
      match ← callSpecial d v "__len__" #[] with
      | some r => lenOfResult r
      | none => throwPy "TypeError" s!"object of type '{← typeName v}' has no len()"
    | _ => throwPy "TypeError" s!"object of type '{← typeName v}' has no len()"
  | _ => throwPy "TypeError" s!"object of type '{← typeName v}' has no len()"

/-- `x in c`. -/
def containsV (d : Dispatch) (c x : Val) : PY Bool := do
  match c with
  | .str s =>
    match x with
    | .str t => return (findSub s.toList.toArray t.toList.toArray 0 s.length).isSome
    | _ => throwPy "TypeError" s!"'in <string>' requires string as left operand, not {← typeName x}"
  | .tuple xs =>
    for y in xs do if ← elemEq d y x then return true
    return false
  | .bytes _ => goBytes
  | .ref a =>
    match ← load a with
    | .list _ =>
      -- by index, re-reading the list (it may change while comparing)
      for i in [0:10000000] do
        match ← load a with
        | .list ys =>
          if i ≥ ys.size then return false
          if ← elemEq d ys[i]! x then return true
        | _ => return false
      return false
    | .dict .. => return (← dictGet? c x).isSome
    | .dview da 0 => return (← dictGet? (.ref da) x).isSome
    | .dview da 2 =>
      match x with
      | .tuple #[k, v] =>
        match ← dictGet? (.ref da) k with
        | some y => elemEq d y v
        | none => return false
      | _ => return false
    | .set es _ _ => checkKey x; return (← findElem es x).isSome
    | .bytearray _ => goBytes
    | .inst .. =>
      match ← callSpecial d c "__contains__" #[x] with
      | some r => truthy d r
      | none => goIter
    | _ => goIter
  | _ => goIter
where
  goBytes : PY Bool := do
    let some b ← bytesOf? c | unsup "bytes"
    match asInt? x with
    | some i =>
      if i < 0 || i > 255 then throwPy "ValueError" "byte must be in range(0, 256)"
      return b.contains i.toNat.toUInt8
    | none =>
      match ← bytesOf? x with
      | some t => return (findSub b t 0 b.size).isSome
      | none => throwPy "TypeError" s!"a bytes-like object is required, not '{← typeName x}'"
  goIter : PY Bool := do
    let it ← iterV d c
    for _ in [0:10000000] do
      match ← nextV d it with
      | some y => if ← elemEq d y x then return true
      | none => return false
    throw .fuel

/-! ## Item assignment and deletion -/

def setItem (d : Dispatch) (v k x : Val) : PY Unit := do
  match v with
  | .ref a =>
    match ← load a with
    | .list xs =>
      match ← load' k with
      | some (lo, hi, st) =>
        let idx ← sliceIdx xs.size lo hi st
        let ys ← iterAll d x
        if (st matches .none) || isContiguous idx then
          let s0 : Nat := match asInt? lo with
            | some i => (if i < 0 then max 0 (i + xs.size) else min i xs.size).toNat
            | none => 0
          let (s, e) := if idx.isEmpty then (s0, s0) else (idx[0]!, idx.back! + 1)
          let xs ← match ← load a with | .list xs => pure xs | _ => unsup "list"
          store a (.list (xs.extract 0 s ++ ys ++ xs.extract e xs.size))
        else unsup "extended slice assignment"
      | none =>
        let i ← toIndex k "list"
        match normIndex i xs.size with
        | some j => store a (.list (xs.set! j x))
        | none => throwPy "IndexError" "list assignment index out of range"
    | .dict .. => dictSet v k x
    | .bytearray b =>
      match ← load' k with
      | some _ => unsup "bytearray slice assignment"
      | none =>
        let i ← toIndex k "bytearray"
        match normIndex i b.size with
        | some j => store a (.bytearray (b.set! j (← byteOf x)))
        | none => throwPy "IndexError" "bytearray index out of range"
    | .inst .. =>
      match ← callSpecial d v "__setitem__" #[k, x] with
      | some _ => pure ()
      | none => throwPy "TypeError" s!"'{← typeName v}' object does not support item assignment"
    | _ => throwPy "TypeError" s!"'{← typeName v}' object does not support item assignment"
  | _ => throwPy "TypeError" s!"'{← typeName v}' object does not support item assignment"
where
  load' (k : Val) : HeapM (Option (Val × Val × Val)) := do
    match k with
    | .ref ka => match ← load ka with
      | .slice lo hi st => return some (lo, hi, st)
      | _ => return none
    | _ => return none

def delIdx {α} [Inhabited α] (xs : Array α) (idx : Array Nat) : Array α := Id.run do
  let mut out := #[]
  for i in [0:xs.size] do if !idx.contains i then out := out.push xs[i]!
  return out

def delItem (d : Dispatch) (v k : Val) : PY Unit := do
  let sl : Option (Val × Val × Val) ← match k with
    | .ref ka => do match ← load ka with
      | .slice lo hi st => pure (some (lo, hi, st))
      | _ => pure none
    | _ => pure none
  match v with
  | .ref a =>
    match ← load a with
    | .list xs =>
      match sl with
      | some (lo, hi, st) => store a (.list (delIdx xs (← sliceIdx xs.size lo hi st)))
      | none =>
        match normIndex (← toIndex k "list") xs.size with
        | some j => store a (.list (xs.eraseIdx! j))
        | none => throwPy "IndexError" "list assignment index out of range"
    | .bytearray b =>
      match sl with
      | some (lo, hi, st) => store a (.bytearray (delIdx b (← sliceIdx b.size lo hi st)))
      | none =>
        match normIndex (← toIndex k "bytearray") b.size with
        | some j => store a (.bytearray (b.eraseIdx! j))
        | none => throwPy "IndexError" "bytearray index out of range"
    | .dict .. => if !(← dictDel v k) then keyErr k
    | .inst .. =>
      match ← callSpecial d v "__delitem__" #[k] with
      | some _ => pure ()
      | none => throwPy "TypeError" s!"'{← typeName v}' object doesn't support item deletion"
    | _ => throwPy "TypeError" s!"'{← typeName v}' object doesn't support item deletion"
  | _ => throwPy "TypeError" s!"'{← typeName v}' object doesn't support item deletion"

end PyLean
