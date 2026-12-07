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

/-! `mapM` over the indices of a range with their membership proofs (`.attach`: an array built
by index) and `forIn'` over a range (`for h : i in [a:b]`), at the head of a run, one element at
a time. -/
theorem run_mapM_range'_attach_succ {α : Type} (s n : Nat) (f : {x // x ∈ List.range' s (n+1)} → JS α) (E h) :
    run (List.mapM f (List.range' s (n+1)).attach) E h = run (do
      let b ← f ⟨s, by simp [List.mem_range'_1]⟩
      let bs ← List.mapM (fun (x : {x // x ∈ List.range' (s+1) n}) =>
        f ⟨x.1, by have := x.2; simp [List.mem_range'_1] at this ⊢; omega⟩) (List.range' (s+1) n).attach
      pure (b :: bs)) E h := by
  congr 1
  change List.mapM f (List.attach (s :: List.range' (s+1) n)) = _
  rw [List.attach_cons]
  refine (List.mapM_cons (f := f) ..).trans ?_
  congr 1; funext b; congr 1
  generalize (List.range' (s + 1) n).attach = l
  induction l with
  | nil => rfl
  | cons a l ih => exact (List.mapM_cons (f := f) ..).trans (by rw [ih, List.mapM_cons]; rfl)

theorem run_mapM_range'_attach_zero {α : Type} (s : Nat) (f : {x // x ∈ List.range' s 0} → JS α) (E h) :
    run (List.mapM f (List.range' s 0).attach) E h = run (pure []) E h := rfl

theorem run_forIn'_range'_succ {β : Type} (s n : Nat) (b : β)
    (f : (a : Nat) → a ∈ List.range' s (n+1) → β → JS (ForInStep β)) (E h) :
    run (forIn' (List.range' s (n+1)) b f) E h = run (do
      match ← f s (by simp [List.mem_range'_1]) b with
      | .done b => pure b
      | .yield b => forIn' (List.range' (s+1) n) b (fun a m b =>
          f a (by simp [List.mem_range'_1] at m ⊢; omega) b)) E h := by
  simp only [List.range'_succ, List.forIn'_cons]
  rfl

theorem run_forIn'_range'_zero {β : Type} (s : Nat) (b : β)
    (f : (a : Nat) → a ∈ List.range' s 0 → β → JS (ForInStep β)) (E h) :
    run (forIn' (List.range' s 0) b f) E h = run (pure b) E h := by
  simp

/-- `Str.cat` is `++` (it differs only in how the kernel evaluates it). -/
@[js_simp] theorem Str.cat_eq (a b : Str) : Str.cat a b = a ++ b := by
  apply Array.ext'; simp [Str.cat]

/-- `Str.rep` is the repeated `++` it replaces. -/
theorem Str.rep_eq (s : Str) (k : Nat) : Str.rep s k = (List.replicate k s).foldl (· ++ ·) #[] := by
  apply Array.ext'
  simp only [Str.rep]
  induction k with
  | zero => rfl
  | succ k ih => simp [List.replicate_succ', List.foldl_append, ih]

end JsLean.Proof

namespace JsLean.Proof
-- Truthiness of a value whose constructor is known (a symbolic string or boolean included).
attribute [js_simp] JsLean.truthy
end JsLean.Proof
