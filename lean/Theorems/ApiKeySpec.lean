import Theorems.ApiKeyBase
import Theorems.ApiKeyVariant
import JsLean.Proof
/-! The callee half of websocketOrigin → apiKey: `verifyApiKey`'s spec as websocketOrigin's
theorems use it (Theorems/WsProof.lean answers the import `./apiKey.js#verifyApiKey` with
`undefined`): with no keys, `verifyApiKey([], logger)` returns `undefined`.

Proved once per version of apiKey.ts, over the translated function alone (`f4`, any link, any
logger), so a change to apiKey.ts that keeps this statement true re-proves only this lemma; the
caller theorems are stated over websocketOrigin's own module and do not mention apiKey's code.
Two versions: supergateway 0e25afe, and the same with `apiKeys.length < 1` for `=== 0`. -/
open JsLean JsLean.Proof

def Eak : Ext := fun name _ _ h => (.error (.unsup name), h)

set_option maxRecDepth 20000
set_option maxHeartbeats 4000000

theorem verifyApiKey_empty_base (lk : Link) (lg : Val) :
    (runWith Eak {} (do let a ← newArray #[]; M_ApiKeyBase.f4 lk .undef #[] #[a, lg])).1 = .ok .undef := by
  simp only [runWith_eq]
  js_run [Eak, M_ApiKeyBase.f4]

theorem verifyApiKey_empty_variant (lk : Link) (lg : Val) :
    (runWith Eak {} (do let a ← newArray #[]; M_ApiKeyVariant.f4 lk .undef #[] #[a, lg])).1 = .ok .undef := by
  simp only [runWith_eq]
  js_run [Eak, M_ApiKeyVariant.f4]
