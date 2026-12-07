import JsLean.Proof.Run
import JsLean.Proof.Attr
/-! Data lemmas the evaluator's simp set needs beyond the default simp set: loops over known
arrays and ranges become one iteration at a time (never the whole range at once, which for
`loopBound`-sized ranges would not fit). -/
namespace JsLean.Proof

attribute [js_simp] Array.mapM_eq_mapM_toList

theorem forIn_range'_succ {β : Type} (s n : Nat) (b : β) (f : Nat → β → JS (ForInStep β)) :
    forIn (List.range' s (n + 1)) b f = (do
      match ← f s b with
      | .done b => pure b
      | .yield b => forIn (List.range' (s + 1) n) b f) := by
  simp [List.range'_succ, List.forIn_cons]; rfl

theorem forIn_range'_zero {β : Type} (s : Nat) (b : β) (f : Nat → β → JS (ForInStep β)) :
    forIn (List.range' s 0) b f = pure b := by
  simp

/-! A loop over a range is stepped one iteration at a time at the head of a run (`js_run`'s
`runLemmas`), never by `simp`: `simp` would go on unrolling inside the iteration's continuation,
which for a `loopBound`-sized range exhausts its recursion. -/
theorem run_forIn_range'_succ {β : Type} (s n : Nat) (b : β) (f : Nat → β → JS (ForInStep β)) (E h) :
    run (forIn (List.range' s (n + 1)) b f) E h = run (do
      match ← f s b with
      | .done b => pure b
      | .yield b => forIn (List.range' (s + 1) n) b f) E h := by
  rw [forIn_range'_succ]

theorem run_forIn_range'_zero {β : Type} (s : Nat) (b : β) (f : Nat → β → JS (ForInStep β)) (E h) :
    run (forIn (List.range' s 0) b f) E h = run (pure b) E h := by
  rw [forIn_range'_zero]

end JsLean.Proof

namespace JsLean.Proof
-- Truthiness of a value whose constructor is known (a symbolic string or boolean included).
attribute [js_simp] JsLean.truthy
end JsLean.Proof
