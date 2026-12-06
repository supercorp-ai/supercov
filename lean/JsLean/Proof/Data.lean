import JsLean.Proof.Run
import JsLean.Proof.Attr
/-! Data lemmas the evaluator's simp set needs beyond the default simp set: loops over known
arrays and ranges become one iteration at a time (never the whole range at once, which for
`loopBound`-sized ranges would not fit). -/
namespace JsLean.Proof

attribute [js_simp] Array.mapM_eq_mapM_toList

@[js_simp] theorem forIn_range'_succ {β : Type} (s n : Nat) (b : β) (f : Nat → β → JS (ForInStep β)) :
    forIn (List.range' s (n + 1)) b f = (do
      match ← f s b with
      | .done b => pure b
      | .yield b => forIn (List.range' (s + 1) n) b f) := by
  simp [List.range'_succ, List.forIn_cons]; rfl

@[js_simp] theorem forIn_range'_zero {β : Type} (s : Nat) (b : β) (f : Nat → β → JS (ForInStep β)) :
    forIn (List.range' s 0) b f = pure b := by
  simp

end JsLean.Proof

namespace JsLean.Proof
-- Truthiness of a value whose constructor is known (a symbolic string or boolean included).
attribute [js_simp] JsLean.truthy
end JsLean.Proof
