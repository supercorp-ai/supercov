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

/-- A value as text, as route 1b's theorems state a function's result (`SgTests/general1b.py`
renders a captured result the same way): strings quoted, numbers and the other primitives as
JavaScript prints them, arrays and plain objects element by element (to `d` levels), a settled
promise as its value, an error as its name and message, any other object by its kind. -/
def render : Nat → Val → JS String
  | 0, _ => return "…"
  | d + 1, v => do
    match v with
    | .str s => return "\"" ++ s.toString ++ "\""
    | .ref a =>
      let o ← load a
      match o.kind with
      | .array => return "[" ++ ",".intercalate (← (arrayElems o).toList.mapM (render d)) ++ "]"
      | .plain => return "{" ++ ",".intercalate (← o.props.toList.mapM fun (k, x) => do
          return "\"" ++ k.toString ++ "\":" ++ (← render d x)) ++ "}"
      | .promise (.fulfilled x) _ => render d x
      | .promise (.rejected x) _ => return "rejects " ++ (← render d x)
      | .promise .pending _ => return "pending"
      | .error n => return "error " ++ n.toString ++ ": " ++ (← describe v)
      | _ => return "object"
    | v => return (← toStr v).toString

/-- Route 1b: what calling the export `name` of the module at `path` with `args` gives, from the
program's start-up (the module evaluated, a closed computation), its jobs run: the result
rendered, `throws <value>`, or why the run could not go on. -/
def callOutcome (P : Prog) (path name : String) (args : JS (Array Val)) : String :=
  outcomeOf (runWith untranslated {} (do
    let f ← exportOf P path name
    let r ← tryCatch (Sum.inl <$> runJobs (P.dispatch fuel) maxJobs (do
        callVal (P.dispatch fuel) f .undef (← args)))
      fun e => match e with
        | .throw v => pure (Sum.inr v)
        | e => throw e
    match r with
    | .inl v => render 6 v
    | .inr v => return "throws " ++ (← render 6 v))).1

/-- The names of the tests `path` records, in order. -/
def testNames (P : Prog) (path : String) : List String :=
  match (runWith untranslated {} (do (← testsOf P path).toList.mapM fun t => do return (← toStr (← nameOf t)).toString)).1 with
  | .ok l => l
  | .error _ => []

end JsLean.Sg
