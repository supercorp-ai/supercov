import Theorems.WsBase
/-! supergateway `websocketOrigin.ts` (parent of 8b15183): its test "a gateway without --cors or a
key accepts every web page origin", as a theorem over the mechanically translated code. -/
open JsLean M_websocketOrigin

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

/-- The target for the JsLean proof layer: true for every origin string, by evaluation it is
checked above on four. Not proved yet: `simp` cannot step through `JS`, and `rfl` stops at
native-only operations. -/
theorem unprotected_accepts (s : Str) : outcome s = "accepted" := by
  sorry
