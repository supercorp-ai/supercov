import Theorems.WsBase
import JsLean.Proof
/-! supergateway `websocketOrigin.ts` (parent of 8b15183): its test "a gateway without --cors or a
key accepts every web page origin", as a theorem over the mechanically translated code. -/
open JsLean JsLean.Proof M_websocketOrigin

/-- The untranslated world: no keys (so `verifyApiKey` gives `undefined`), a logger that does
nothing, and a `done` that ends the run with what it was told. -/
def E : Ext := fun name _this args h =>
  if name == "./apiKey.js#verifyApiKey" then (.ok .undef, h)
  else if name == "log.info" then (.ok .undef, h)
  else if name == "done" then
    match args[0]? with
    | some (Val.bool true) => (.error (.throw (.str (Str.ofString "accepted"))), h)
    | _ => (.error (.throw (.str (Str.ofString "refused"))), h)
  else (.error (.unsup name), h)

/-- `verifyWebSocket(undefined, [], logger)`, then its check on an upgrade with `Origin: s`. -/
def scenario (s : Str) : JS Val := do
  let mod ← init 1000
  let d := dispatch 1000 mod
  let v ← callValP d (← cellGet (mod[0]!)) .undef #[.undef, ← newArray #[], .ext "log"]
  let hd ← newObject #[(Str.ofString "origin", .str s)]
  let rq ← newObject #[(Str.ofString "headers", hd)]
  let info ← newObject #[(Str.ofString "req", rq)]
  callValP d v .undef #[info, .ext "done"]

def outcome (s : Str) : String :=
  match (runWith E {} (scenario s)).1 with
  | .error (.throw (.str r)) => r.toString
  | .error (.unsup w) => s!"unsup {w}"
  | .error .fuel => "fuel"
  | .error (.throw _) => "threw"
  | .ok _ => "returned"

#eval ["https://evil.example", "null", "", "http://localhost:3000"].map (outcome ∘ Str.ofString)

set_option maxRecDepth 20000
set_option maxHeartbeats 4000000

/-- The test "a gateway without --cors or a key accepts every web page origin", for every origin
string: `js_run` evaluates the translated module (its top level, `verifyWebSocket(undefined, [],
logger)`, then the check of an upgrade with `Origin: s`) symbolically in `s`. -/
theorem unprotected_accepts (s : Str) : outcome s = "accepted" := by
  simp only [outcome, runWith_eq]
  js_run [E]

/-! ## The same check under other configurations -/

/-- `verifyWebSocket(cors, [], logger)` (`cors` built by a program, so it can be an array), then
its check on an upgrade whose headers are `hdrs`. -/
def scenarioW (cors : JS Val) (hdrs : Array (Key × Val)) : JS Val := do
  let mod ← init 1000
  let d := dispatch 1000 mod
  let c ← cors
  let v ← callValP d (← cellGet (mod[0]!)) .undef #[c, ← newArray #[], .ext "log"]
  let hd ← newObject hdrs
  let rq ← newObject #[(Str.ofString "headers", hd)]
  let info ← newObject #[(Str.ofString "req", rq)]
  callValP d v .undef #[info, .ext "done"]

def outcomeW (cors : JS Val) (hdrs : Array (Key × Val)) : String :=
  match (runWith E {} (scenarioW cors hdrs)).1 with
  | .error (.throw (.str r)) => r.toString
  | .error (.unsup w) => s!"unsup {w}"
  | .error .fuel => "fuel"
  | .error (.throw _) => "threw"
  | .ok _ => "returned"

def listed : JS Val := newArray #[.str (Str.ofString "https://a.example")]

#eval [outcomeW listed #[(Str.ofString "origin", .str (Str.ofString "https://b.example"))],
  outcomeW listed #[(Str.ofString "origin", .str (Str.ofString "https://a.example"))],
  outcomeW (pure .undef) #[], outcomeW (pure (.bool true)) #[], outcomeW listed #[]]

/-- With `--cors https://a.example` and no keys, an upgrade from any other origin is refused
(with a 403 and the JSON-RPC error body, which `E`'s `done` does not look at). -/
theorem listed_refuses_others (s : Str) (h : s ≠ Str.ofString "https://a.example") :
    outcomeW listed #[(Str.ofString "origin", .str s)] = "refused" := by
  have h' : Str.ofString "https://a.example" ≠ s := fun e => h e.symm
  simp only [outcomeW, runWith_eq]
  js_run [E, listed]

/-- An upgrade without an `Origin` header (not from a web page) is accepted whatever `--cors`
says: unset, `true`, or a list. -/
theorem no_origin_accepts :
    ∀ cors ∈ [pure .undef, pure (.bool true), listed], outcomeW cors #[] = "accepted" := by
  simp only [List.mem_cons, List.mem_nil_iff, or_false, forall_eq_or_imp, forall_eq]
  refine ⟨?_, ?_, ?_⟩ <;> (simp only [outcomeW, runWith_eq]; js_run [E, listed])
