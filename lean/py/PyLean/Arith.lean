import PyLean.Repr
/-!
# Arithmetic and other binary operators
-/
namespace PyLean

def opDunders (op : String) : String × String × String :=
  match op with
  | "+" => ("__add__", "__radd__", "__iadd__")
  | "-" => ("__sub__", "__rsub__", "__isub__")
  | "*" => ("__mul__", "__rmul__", "__imul__")
  | "/" => ("__truediv__", "__rtruediv__", "__itruediv__")
  | "//" => ("__floordiv__", "__rfloordiv__", "__ifloordiv__")
  | "%" => ("__mod__", "__rmod__", "__imod__")
  | "**" => ("__pow__", "__rpow__", "__ipow__")
  | "<<" => ("__lshift__", "__rlshift__", "__ilshift__")
  | ">>" => ("__rshift__", "__rrshift__", "__irshift__")
  | "&" => ("__and__", "__rand__", "__iand__")
  | "|" => ("__or__", "__ror__", "__ior__")
  | "^" => ("__xor__", "__rxor__", "__ixor__")
  | _ => ("__matmul__", "__rmatmul__", "__imatmul__")

def intAnd (a b : Int) : Int :=
  match a, b with
  | .ofNat x, .ofNat y => .ofNat (x &&& y)
  | .negSucc x, .ofNat y | .ofNat y, .negSucc x => .ofNat (y ^^^ (y &&& x))
  | .negSucc x, .negSucc y => .negSucc (x ||| y)

def intOr (a b : Int) : Int :=
  match a, b with
  | .ofNat x, .ofNat y => .ofNat (x ||| y)
  | .negSucc x, .ofNat y | .ofNat y, .negSucc x => .negSucc (x ^^^ (x &&& y))
  | .negSucc x, .negSucc y => .negSucc (x &&& y)

def intXor (a b : Int) : Int :=
  match a, b with
  | .ofNat x, .ofNat y => .ofNat (x ^^^ y)
  | .negSucc x, .ofNat y | .ofNat y, .negSucc x => .negSucc (x ^^^ y)
  | .negSucc x, .negSucc y => .ofNat (x ^^^ y)

def intOp (op : String) (a b : Int) : HeapM Val := do
  match op with
  | "+" => return .int (a + b)
  | "-" => return .int (a - b)
  | "*" => return .int (a * b)
  | "//" => if b == 0 then throwPy "ZeroDivisionError" "integer division or modulo by zero" else return .int (Int.fdiv a b)
  | "%" => if b == 0 then throwPy "ZeroDivisionError" "integer division or modulo by zero" else return .int (Int.fmod a b)
  | "/" =>
    if b == 0 then throwPy "ZeroDivisionError" "division by zero"
    if a.natAbs > maxExact.natAbs || b.natAbs > maxExact.natAbs then unsup "true division of large ints"
    return .float (Float.ofInt a / Float.ofInt b)
  | "**" =>
    if b < 0 then unsup "int ** negative int"
    if b > 100000 then unsup "huge power"
    return .int (a ^ b.toNat)
  | "<<" => if b < 0 then throwPy "ValueError" "negative shift count" else
      if b > 100000 then unsup "huge shift" else return .int (a * (2 ^ b.toNat : Nat))
  | ">>" => if b < 0 then throwPy "ValueError" "negative shift count" else
      return .int (Int.fdiv a (2 ^ (min b 100000).toNat : Nat))
  | "&" => return .int (intAnd a b)
  | "|" => return .int (intOr a b)
  | "^" => return .int (intXor a b)
  | _ => unsup s!"int {op}"

def floatOp (op : String) (a b : Float) : HeapM Val := do
  match op with
  | "+" => return .float (a + b)
  | "-" => return .float (a - b)
  | "*" => return .float (a * b)
  | "/" => if b == 0 then throwPy "ZeroDivisionError" "float division by zero" else return .float (a / b)
  | _ => unsup s!"float {op}"

def repeatArr {α} (xs : Array α) (n : Int) : Array α := Id.run do
  let mut out := #[]
  for _ in [0:n.toNat] do out := out ++ xs
  return out

/-- A built-in binary operation; `none` is `NotImplemented` (or a type error found later). -/
def biBinop (d : Dispatch) (op : String) (a b : Val) : PY (Option Val) := do
  -- bool op bool for & | ^ stays bool
  match a, b with
  | .bool x, .bool y =>
    match op with
    | "&" => return some (.bool (x && y))
    | "|" => return some (.bool (x || y))
    | "^" => return some (.bool (x != y))
    | _ => pure ()
  | _, _ => pure ()
  match asInt? a, asInt? b with
  | some i, some j => return some (← intOp op i j)
  | _, _ => pure ()
  match a, b with
  | .float x, .float y => return some (← floatOp op x y)
  | .float x, y => if let some j := asInt? y then return some (← floatOp op x (← intToFloat j))
  | x, .float y => if let some i := asInt? x then return some (← floatOp op (← intToFloat i) y)
  | _, _ => pure ()
  match op, a, b with
  | "+", .str x, .str y => return some (.str (x ++ y))
  | "*", .str x, n | "*", n, .str x =>
    match asInt? n with
    | some k => return some (.str (String.join (List.replicate k.toNat x)))
    | none => return none
  | "%", .str x, _ =>
    let r ← percentFormat d false (x.toList.toArray.map (·.toNat)) b
    return some (.str (String.ofList (r.toList.map Char.ofNat)))
  | "+", .tuple x, .tuple y => return some (.tuple (x ++ y))
  | "*", .tuple x, n | "*", n, .tuple x =>
    match asInt? n with
    | some k => return some (.tuple (repeatArr x k))
    | none => return none
  | _, _, _ => pure ()
  -- bytes and bytearray: the result has the left operand's type
  let ab ← bytesOf? a
  let bb ← bytesOf? b
  let leftIsBa ← match a with
    | .ref r => do pure ((← load r) matches .bytearray _)
    | _ => pure false
  let mk := fun (x : Bytes) => if leftIsBa then alloc (.bytearray x) else pure (.bytes x)
  match op, ab, bb with
  | "+", some x, some y => return some (← mk (x ++ y))
  | "*", some x, none => if let some k := asInt? b then return some (← mk (repeatArr x k))
  | "*", none, some y =>
    if let some k := asInt? a then
      let rightIsBa ← match b with
        | .ref r => do pure ((← load r) matches .bytearray _)
        | _ => pure false
      return some (← if rightIsBa then alloc (.bytearray (repeatArr y k)) else pure (.bytes (repeatArr y k)))
  | "%", some x, _ =>
    let r ← percentFormat d true (x.map (·.toNat)) b
    return some (← mk (r.map (·.toUInt8)))
  | _, _, _ => pure ()
  match a, b with
  | .ref x, .ref y =>
    match ← load x, ← load y with
    | .list xs, .list ys => if op == "+" then return some (← newList (xs ++ ys))
    | .set s1 _ f1, .set s2 _ _ =>
      let mut out : Array Val := #[]
      match op with
      | "|" =>
        out := s1
        for e in s2 do
          if (← findElem out e).isNone then out := out.push e
      | "&" =>
        for e in s1 do
          if (← findElem s2 e).isSome then out := out.push e
      | "-" =>
        for e in s1 do
          if (← findElem s2 e).isNone then out := out.push e
      | "^" =>
        for e in s1 do
          if (← findElem s2 e).isNone then out := out.push e
        for e in s2 do
          if (← findElem s1 e).isNone then out := out.push e
      | _ => return none
      return some (← alloc (.set out 0 f1))
    | .dict e1 _, .dict e2 _ =>
      if op == "|" then
        let r ← newDict e1
        for (k, v) in e2 do dictSet r k v
        return some r
    | _, _ => pure ()
  | .ref x, n =>
    if let .list xs ← load x then if op == "*" then if let some k := asInt? n then return some (← newList (repeatArr xs k))
  | n, .ref y =>
    if let .list ys ← load y then if op == "*" then if let some k := asInt? n then return some (← newList (repeatArr ys k))
  | _, _ => pure ()
  return none

/-- The `TypeError` CPython raises when neither side implements `op`. -/
def binopError {α} (op : String) (a b : Val) : HeapM α := do
  let ta ← typeName a
  let tb ← typeName b
  match op, a with
  | "+", .str _ => throwPy "TypeError" s!"can only concatenate str (not \"{tb}\") to str"
  | "+", .tuple _ => throwPy "TypeError" s!"can only concatenate tuple (not \"{tb}\") to tuple"
  | "+", .bytes _ => throwPy "TypeError" s!"can't concat {tb} to bytes"
  | _, _ =>
    if op == "+" && ta == "list" then throwPy "TypeError" s!"can only concatenate list (not \"{tb}\") to list"
    if op == "+" && ta == "bytearray" then throwPy "TypeError" s!"can't concat {tb} to bytearray"
    if op == "*" && (["str", "bytes", "bytearray", "list", "tuple"].contains ta || ["str", "bytes", "bytearray", "list", "tuple"].contains tb) then
      throwPy "TypeError" s!"can't multiply sequence by non-int of type '{if ["str", "bytes", "bytearray", "list", "tuple"].contains ta then tb else ta}'"
    throwPy "TypeError" s!"unsupported operand type(s) for {op}: '{ta}' and '{tb}'"

/-- One side of a binary operation through a user-defined method. -/
def userSlot (d : Dispatch) (name : String) (a b : Val) : PY (Option Val) := do
  match ← lookupMro (← mroOf (← typeOf a)) name with
  | some (f, owner@(.ref _)) =>
    let r ← callV d (← bindFound d f a owner) #[b]
    return if isNotImpl r then none else some r
  | _ => return none

/-- `a op b`. -/
def binop (d : Dispatch) (op : String) (a b : Val) : PY Val := do
  let ua ← isUserObj a
  let ub ← isUserObj b
  if !ua && !ub then
    match ← biBinop d op a b with
    | some r => return r
    | none => binopError op a b
  let (fwd, rev, _) := opDunders op
  let ta ← typeOf a
  let tb ← typeOf b
  let revFirst := ub && !sameClass ta tb && (← isSubclass tb ta)
  if revFirst then
    if let some r ← userSlot d rev b a then return r
  if ua then
    if let some r ← userSlot d fwd a b then return r
  else
    -- built-in left operand with a user-defined right one: only `%` formatting accepts it
    if op == "%" then
      if let some r ← biBinop d op a b then return r
  if ub && !revFirst then
    if let some r ← userSlot d rev b a then return r
  binopError op a b

/-- `a op= b`. -/
def inplace (d : Dispatch) (op : String) (a b : Val) : PY Val := do
  match a with
  | .ref r =>
    match ← load r with
    | .list xs =>
      if op == "+" then store r (.list (xs ++ (← iterAll d b))); return a
      if op == "*" then
        match asInt? b with
        | some k => store r (.list (repeatArr xs k)); return a
        | none => pure ()
    | .bytearray x =>
      if op == "+" then
        match ← bytesOf? b with
        | some y =>
          -- re-load: `b` may be the same bytearray
          match ← load r with
          | .bytearray x' => store r (.bytearray (x' ++ y)); return a
          | _ => pure ()
        | none => throwPy "TypeError" s!"can't concat {← typeName b} to bytearray"
      let _ := x
    | .set s1 _ fr =>
      if !fr then
        match b with
        | .ref rb =>
          if let .set s2 _ _ ← load rb then
            let mut out := s1
            match op with
            | "|" =>
              for e in s2 do
                if (← findElem out e).isNone then out := out.push e
            | "&" =>
              out := #[]
              for e in s1 do
                if (← findElem s2 e).isSome then out := out.push e
            | "-" =>
              out := #[]
              for e in s1 do
                if (← findElem s2 e).isNone then out := out.push e
            | _ => unsup s!"set {op}="
            let ver := match ← load r with | .set _ v _ => v + 1 | _ => 0
            store r (.set out ver false); return a
        | _ => pure ()
    | .dict .. =>
      if op == "|" then
        for kv in ← iterAll d (← d (.builtin "dict.items") #[b] #[]) do
          match kv with
          | .tuple #[k, v] => dictSet a k v
          | _ => unsup "dict |="
        return a
    | .inst .. =>
      let (_, _, idunder) := opDunders op
      match ← lookupMro (← mroOf (← typeOf a)) idunder with
      | some (f, owner@(.ref _)) =>
        let res ← callV d (← bindFound d f a owner) #[b]
        if !isNotImpl res then return res
      | _ => pure ()
    | _ => pure ()
  | _ => pure ()
  binop d op a b

/-- Unary `-`, `+`, `~`. -/
def unop (d : Dispatch) (op : String) (a : Val) : PY Val := do
  match asInt? a with
  | some i =>
    match op with
    | "-" => return .int (-i)
    | "+" => return .int i
    | _ => return .int (-i - 1)
  | none =>
  match a, op with
  | .float f, "-" => return .float (-f)
  | .float f, "+" => return .float f
  | _, _ =>
    let name := match op with | "-" => "__neg__" | "+" => "__pos__" | _ => "__invert__"
    if ← isUserObj a then
      if let some r ← callSpecial d a name #[] then return r
    throwPy "TypeError" s!"bad operand type for unary {op}: '{← typeName a}'"

end PyLean
