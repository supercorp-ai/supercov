import SgTheorems.Prog
import JsLean.Proof
/-!
# Running one of supergateway's tests over the translated program

`SgTests/gen.sh` translates a test file together with `src/`, its `node:test` and
`node:assert/strict` replaced by the shims in `SgTests/shim/`. Evaluating the test module only
records its tests (in the shim's `tests` array); `outcome path i` runs the body of the `i`-th
one (in registration order) with a context, drains the job queue, and says how it ended:
`"pass"` when the body returned, or its promise fulfilled, with no assertion failing. Each test
file has its own program (`P`: the modules it reaches, `SgGen.P_<test module>.prog`).
-/
namespace JsLean.Sg
open JsLean

def fuel : Nat := 100000
def maxJobs : Nat := 100000
def shimPath : String := "tests/__sg/test.ts"

/-- The environment a theorem states its test in: the checkout at `/supergateway` on Linux, no
environment variables set. Every other untranslated call is not answered, so a test that
reaches one is not converted. -/
def untranslated : Ext := fun name _ _ h =>
  if name.startsWith "env:" && name.endsWith "#import.meta.url" then
    (.ok (.str (Str.ofString ("file:///supergateway/" ++ ((name.drop 4).toString.dropEnd 16).toString))), h)
  else if name == "env:project.root" || name == "env:process.cwd()" then
    (.ok (.str (Str.ofString "/supergateway")), h)
  else if name == "env:process.platform" then (.ok (.str (Str.ofString "linux")), h)
  else if name.startsWith "env:process.env." then (.ok .undef, h)
  else (.error (.unsup s!"untranslated {name}"), h)

def exportOf (P : Prog) (path name : String) : JS Val := do
  let some mi := P.moduleIndex path | unsup s!"no module {path}"
  P.evaluate fuel mi
  let some (k, s) := ((P.exportTable[mi]?).getD []).lookup name | unsup s!"no export {name}"
  cellGet (((← get).modules[k]!)[s]!)

/-- The recorded tests of the module at `path`, as `(name, body)`. -/
def testsOf (P : Prog) (path : String) : JS (Array Val) := do
  let some mi := P.moduleIndex path | unsup s!"no module {path}"
  P.evaluate fuel mi
  let .ref a ← exportOf P shimPath "tests" | unsup "tests is not an array"
  return arrayElems (← load a)

def nameOf (t : Val) : JS Val := getProp t (Str.ofString "name")

/-- Start the `i`-th test's body (with `extra` arguments after the context); its result (a
promise for an `async` body). -/
def startTest (P : Prog) (path : String) (i : Nat) (extra : Array Val := #[]) : JS Val := do
  let ts ← testsOf P path
  let some t := ts[i]? | unsup s!"no test {i}"
  let ctx ← callVal (P.dispatch fuel) (← exportOf P shimPath "context") .undef #[← nameOf t]
  callVal (P.dispatch fuel) (← getProp t (Str.ofString "fn")) .undef (#[ctx] ++ extra)

def describe (v : Val) : JS String := do
  match v with
  | .ref a =>
    match (← load a).kind with
    | .error _ => return (← toStr (← getProp v (Str.ofString "message"))).toString
    | _ => return "a non-error object"
  | v => return (← toStr v).toString

/-- How the `i`-th test of `path` ends: `"pass"`, `"fail: <message>"`, `"pending"` (its
promise never settled), or why the run could not go on (`"unsup …"`, `"fuel"`). -/
def runTest (P : Prog) (path : String) (i : Nat) (extra : Array Val := #[]) : JS String := do
  let r ← tryCatch (runJobs (P.dispatch fuel) maxJobs (Sum.inl <$> startTest P path i extra))
    fun e => match e with
      | .throw v => pure (Sum.inr v)
      | e => throw e
  match r with
  | .inr v => return s!"fail: {← describe v}"
  | .inl (.ref a) =>
    match (← load a).kind with
    | .promise .pending _ => return "pending"
    | .promise (.rejected e) _ => return s!"fail: {← describe e}"
    | _ => return "pass"
  | .inl _ => return "pass"

def outcomeOf : Except Abrupt String → String
  | .ok s => s
  | .error (.unsup w) => s!"unsup {w}"
  | .error .fuel => "fuel"
  | .error (.throw _) => "threw"

/-- The outcome and the modules the run evaluated (for the screen's dependency record). -/
def outcomeModules (P : Prog) (path : String) (i : Nat) : String × List Nat :=
  let (r, h) := runWith untranslated {} (runTest P path i)
  (outcomeOf r, (h.modState.toList.zipIdx.filter (·.1 == 2)).map (·.2))

def outcome (P : Prog) (path : String) (i : Nat) : String :=
  match (runWith untranslated {} (runTest P path i)).1 with
  | .ok s => s
  | .error (.unsup w) => s!"unsup {w}"
  | .error .fuel => "fuel"
  | .error (.throw _) => "threw"

/-- How the `i`-th test of `path` ends when its lifted constant is `x`: SgTests/lift.mjs makes
one constant of the test's body a second parameter of its function, `x` here. Start-up (the
modules, the tests' registration) does not see `x`, so it stays a closed computation. -/
def outcomeLifted (P : Prog) (path : String) (i : Nat) (x : Val) : String :=
  outcomeOf (runWith untranslated {} (runTest P path i #[x])).1

/-- A value as route 1b's theorems state a function's result (`SgTests/general1b.py` writes a
captured result the same way): primitives as they are (a number stays a `Float` term: neither
the kernel nor `simp` evaluates `Float` operations, so a result computed from one is stated as
the computation), arrays and plain objects element by element, a settled promise as its value, an
error by name and message, any other object by its kind. -/
inductive Shape where
  | str (s : String)
  | num (f : Float)
  | bool (b : Bool)
  | null
  | undef
  | arr (xs : List Shape)
  | obj (props : List (String × Shape))
  | rejects (x : Shape)
  | pending
  | error (name message : String)
  | other (kind : String)
  | cut
  deriving BEq, Repr, Inhabited

/-- `v` as a `Shape`, to `d` levels. -/
def shapeOf : Nat → Val → JS Shape
  | 0, _ => return .cut
  | d + 1, v => do
    match v with
    | .str s => return .str s.toString
    | .num f => return .num f
    | .bool b => return .bool b
    | .null => return .null
    | .undef => return .undef
    | .ref a =>
      let o ← load a
      match o.kind with
      | .array => return .arr (← (arrayElems o).toList.mapM (shapeOf d))
      | .plain => return .obj (← o.props.toList.mapM fun (k, x) => do return (k.toString, ← shapeOf d x))
      | .promise (.fulfilled x) _ => shapeOf d x
      | .promise (.rejected x) _ => return .rejects (← shapeOf d x)
      | .promise .pending _ => return .pending
      | .error n => return .error n.toString (← describe v)
      | _ => return .other "object"
    | _ => return .other "value"

/-- Outcomes compare by value (the `#guard` of a captured result). -/
instance {ε α : Type} [BEq ε] [BEq α] : BEq (Except ε α) where
  beq
    | .ok a, .ok b => a == b
    | .error a, .error b => a == b
    | _, _ => false

/-- Route 1b: what calling the export `name` of the module at `path` with `args` gives, from the
program's start-up (the module evaluated, a closed computation), its jobs run: `.ok` the result's
shape, `.error` the thrown value's (`throws`), or why the run could not go on. -/
def callOutcome (P : Prog) (path name : String) (args : JS (Array Val)) : Except String (Except Shape Shape) :=
  match (runWith untranslated {} (do
    let f ← exportOf P path name
    let r ← tryCatch (Sum.inl <$> runJobs (P.dispatch fuel) maxJobs (do
        callVal (P.dispatch fuel) f .undef (← args)))
      fun e => match e with
        | .throw v => pure (Sum.inr v)
        | e => throw e
    match r with
    | .inl v => return Except.ok (← shapeOf 6 v)
    | .inr v => return Except.error (← shapeOf 6 v))).1 with
  | .ok r => .ok r
  | .error e => .error (outcomeOf (.error e))

/-- The names of the tests `path` records, in order. -/
def testNames (P : Prog) (path : String) : List String :=
  match (runWith untranslated {} (do (← testsOf P path).toList.mapM fun t => do return (← toStr (← nameOf t)).toString)).1 with
  | .ok l => l
  | .error _ => []

end JsLean.Sg
