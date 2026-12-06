import JsLean
import JsLean.Proof.Attr
/-!
# The heap's Braun tree: a read after an allocation

`Heap.tree` holds objects `0 … n-1` in a Braun tree (`ObjTree`). A symbolic run (a theorem over
any heap, as a callee's specification is) needs the array laws it replaces: an allocation adds
the object at the next reference and leaves every other read as it was.
-/
namespace JsLean

/-- `t` is a Braun tree of `n` objects: the root, then the odd indices on the left
(`⌈(n-1)/2⌉` of them) and the even ones on the right (`⌊(n-1)/2⌋`). -/
def ObjTree.wf : ObjTree → Nat → Bool
  | .nil, n => n == 0
  | .node _ l r, n => n != 0 && l.wf (n / 2) && r.wf ((n - 1) / 2)

def ObjTree.WF (t : ObjTree) (n : Nat) : Prop := t.wf n = true

theorem ObjTree.wf_node {o : Obj} {l r : ObjTree} {n : Nat} (h : (ObjTree.node o l r).WF n) :
    ∃ m, n = m + 1 ∧ l.WF ((m + 1) / 2) ∧ r.WF (m / 2) := by
  simp only [WF, wf, Bool.and_eq_true, bne_iff_ne] at h
  obtain ⟨⟨hn, hl⟩, hr⟩ := h
  refine ⟨n - 1, by omega, ?_, ?_⟩
  · have : n - 1 + 1 = n := by omega
    rw [this]; exact hl
  · exact hr

theorem ObjTree.wf_mk {o : Obj} {l r : ObjTree} {m : Nat} (hl : l.WF ((m + 1) / 2)) (hr : r.WF (m / 2)) :
    (ObjTree.node o l r).WF (m + 1) := by
  unfold WF at hl hr
  simp only [WF, wf, Bool.and_eq_true, bne_iff_ne, Nat.add_sub_cancel]
  exact ⟨⟨by omega, hl⟩, hr⟩

theorem ObjTree.get?_none {t : ObjTree} {n i : Nat} (h : t.WF n) (hi : n ≤ i) : t.get? i = none := by
  induction t generalizing n i with
  | nil => rfl
  | node o l r ihl ihr =>
    obtain ⟨m, rfl, hl, hr⟩ := wf_node h
    have h0 : (i == 0) = false := by simp; omega
    simp only [get?, h0, Bool.cond_false]
    by_cases ho : i % 2 = 1
    · have : (i % 2 == 1) = true := by simp [ho]
      simp only [this, Bool.cond_true]; exact ihl hl (by omega)
    · have : (i % 2 == 1) = false := by simp [ho]
      simp only [this, Bool.cond_false]; exact ihr hr (by omega)

theorem ObjTree.snoc_wf {t : ObjTree} {n : Nat} (x : Obj) (h : t.WF n) : (t.snoc n x).WF (n + 1) := by
  induction t generalizing n with
  | nil =>
    have : n = 0 := by simpa [WF, wf] using h
    subst this; rfl
  | node o l r ihl ihr =>
    obtain ⟨m, rfl, hl, hr⟩ := wf_node h
    by_cases ho : (m + 1) % 2 = 1
    · have : ((m + 1) % 2 == 1) = true := by simp [ho]
      simp only [snoc, this, Bool.cond_true]
      refine wf_mk ?_ ?_
      · have e : (m + 1 + 1) / 2 = (m + 1) / 2 + 1 := by omega
        rw [e]; exact ihl hl
      · have e : (m + 1) / 2 = m / 2 := by omega
        rw [e]; exact hr
    · have : ((m + 1) % 2 == 1) = false := by simp [ho]
      simp only [snoc, this, Bool.cond_false]
      refine wf_mk ?_ ?_
      · have e : (m + 1 + 1) / 2 = (m + 1) / 2 := by omega
        rw [e]; exact hl
      · have e1 : (m + 1) / 2 - 1 = m / 2 := by omega
        have e2 : (m + 1) / 2 = m / 2 + 1 := by omega
        rw [e1] at *; rw [e2]; exact ihr hr

theorem ObjTree.get?_snoc {t : ObjTree} {n : Nat} (x : Obj) (i : Nat) (h : t.WF n) :
    (t.snoc n x).get? i = if i = n then some x else t.get? i := by
  induction t generalizing n i with
  | nil =>
    have : n = 0 := by simpa [WF, wf] using h
    subst this; cases i <;> simp [snoc, get?]
  | node o l r ihl ihr =>
    obtain ⟨m, rfl, hl, hr⟩ := wf_node h
    by_cases i0 : i = 0
    · subst i0; simp [snoc, get?]; split <;> rfl
    have h0 : (i == 0) = false := by simp [i0]
    by_cases ho : (m + 1) % 2 = 1
    · have hs : ((m + 1) % 2 == 1) = true := by simp [ho]
      simp only [snoc, hs, Bool.cond_true, get?, h0, Bool.cond_false]
      by_cases io : i % 2 = 1
      · have : (i % 2 == 1) = true := by simp [io]
        simp only [this, Bool.cond_true]; rw [ihl (i / 2) hl]
        by_cases e : i = m + 1
        · simp [e]
        · have : i / 2 ≠ (m + 1) / 2 := by omega
          simp [e, this]
      · have : (i % 2 == 1) = false := by simp [io]
        simp only [this, Bool.cond_false]
        have : i ≠ m + 1 := by omega
        simp [this]
    · have hs : ((m + 1) % 2 == 1) = false := by simp [ho]
      simp only [snoc, hs, Bool.cond_false, get?, h0, Bool.cond_false]
      by_cases io : i % 2 = 1
      · have : (i % 2 == 1) = true := by simp [io]
        simp only [this, Bool.cond_true]
        have : i ≠ m + 1 := by omega
        simp [this]
      · have : (i % 2 == 1) = false := by simp [io]
        simp only [this, Bool.cond_false]
        have e1 : (m + 1) / 2 - 1 = m / 2 := by omega
        rw [e1, ihr (i / 2 - 1) hr]
        by_cases e : i = m + 1
        · simp [e]; omega
        · have : i / 2 - 1 ≠ m / 2 := by omega
          simp [e, this]

/-- `Heap.get?` reads only the two object stores. -/
def getIn (objs : Array Obj) (t : Objs) (a : Nat) : Option Obj :=
  cond (Nat.blt a treeBase) objs[a]? (t.tree.get? (a - treeBase))

theorem Heap.get?_eq (h : Heap) (a : Ref) : h.get? a = getIn h.objs h.tree a := rfl

/-- The tree holds exactly `size` objects. -/
def Objs.WF (t : Objs) : Prop := t.tree.wf t.size = true

def Heap.WF (h : Heap) : Prop := h.tree.WF

theorem Objs.size_push (t : Objs) (o : Obj) : (t.push o).size = t.size + 1 := rfl

theorem Objs.wf_push {t : Objs} (hw : t.WF) (o : Obj) : (t.push o).WF :=
  ObjTree.snoc_wf (t := t.tree) o hw

theorem getIn_push {t : Objs} (hw : t.WF) (objs : Array Obj) (o : Obj) (a : Nat) :
    getIn objs (t.push o) a = if a = treeBase + t.size then some o else getIn objs t a := by
  unfold getIn
  by_cases hb : a < treeBase
  · have : Nat.blt a treeBase = true := by simp [Nat.blt_eq, hb]
    simp only [this, Bool.cond_true]
    have : a ≠ treeBase + t.size := by omega
    simp [this]
  · have : Nat.blt a treeBase = false := by
      cases e : Nat.blt a treeBase
      · rfl
      · exact absurd (Nat.blt_eq.mp e) hb
    simp only [this, Bool.cond_false, Objs.push]
    rw [ObjTree.get?_snoc o _ hw]
    by_cases e : a = treeBase + t.size
    · subst e; simp
    · have : a - treeBase ≠ t.size := by omega
      simp [e, this]

/-- A reference that reads an object is below the next one `alloc` gives. -/
theorem lt_of_getIn {t : Objs} (hw : t.WF) {objs : Array Obj} {a : Nat} {o : Obj}
    (ha : getIn objs t a = some o) : a < treeBase + t.size := by
  unfold getIn at ha
  by_cases hb : a < treeBase
  · omega
  · have : Nat.blt a treeBase = false := by
      cases e : Nat.blt a treeBase
      · rfl
      · exact absurd (Nat.blt_eq.mp e) hb
    simp only [this, Bool.cond_false] at ha
    refine Nat.lt_of_not_le fun hc => ?_
    rw [ObjTree.get?_none hw (by omega)] at ha
    cases ha

/-! A run from a concrete heap keeps its tree in constructor form: an allocation onto a literal
tree is evaluated (along one path, `log n` nodes), so reads (`Heap.get?`, decided by the kernel)
never re-evaluate the allocations before them. A symbolic tree (`h.tree`) is left as it is. -/
@[js_simp] theorem Objs.push_mk (n : Nat) (t : ObjTree) (o : Obj) :
    (Objs.mk n t).push o = ⟨n + 1, t.snoc n o⟩ := rfl
@[js_simp] theorem ObjTree.snoc_nil (n : Nat) (x : Obj) : ObjTree.nil.snoc n x = .node x .nil .nil := rfl
@[js_simp] theorem ObjTree.snoc_node (o : Obj) (l r : ObjTree) (n : Nat) (x : Obj) :
    (ObjTree.node o l r).snoc n x =
      cond (n % 2 == 1) (.node o (l.snoc (n / 2) x) r) (.node o l (r.snoc (n / 2 - 1) x)) := rfl

end JsLean
