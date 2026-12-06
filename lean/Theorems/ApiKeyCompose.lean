import Theorems.ApiKeyBase
import Theorems.ApiKeyVariant
import Theorems.WsBase
import JsLean.Proof
open JsLean JsLean.Proof

/-- What `newArray #[]` allocates. -/
def emptyArr : Obj := { kind := .array, props := #[] }

/-- `verifyApiKey`'s spec, with its heap effect left open: called with an empty array of keys
and any logger, it returns `undefined`, and all it does to the heap is append two objects,
whatever they hold (`J1` may depend on the logger). -/
def Spec (g : Link → Val → Array Val → Array Val → JS Val) (J1 : Val → Obj) (J2 : Obj) : Prop :=
  ∀ (lk : Link) (c : Array Val) (a : Ref) (lg : Val) (E : Ext) (h : Heap),
    h.tree.WF → h.get? a = some emptyArr →
    run (g lk .undef c #[.ref a, lg]) E h = ((.ok .undef, { h with tree := (h.tree.push (J1 lg)).push J2 }), #[])

def loggerCell (lg : Val) : Obj := { kind := .cell, props := #[(#[], lg)] }
def tdzCell : Obj := { kind := .cell, props := #[] }

set_option maxRecDepth 20000
set_option maxHeartbeats 4000000

theorem spec_base : Spec M_ApiKeyBase.f4 loggerCell tdzCell := by
  intro lk c a lg E h hw ha
  rw [Heap.get?_eq] at ha
  have := lt_of_getIn hw ha
  have h1 : (a : Nat) ≠ treeBase + h.tree.size := Nat.ne_of_lt this
  have h2 : (a : Nat) ≠ treeBase + (h.tree.size + 1) := by
    rw [← Nat.add_assoc]; exact Nat.ne_of_lt (Nat.lt_succ_of_lt this)
  have hw1 := Objs.wf_push hw (loggerCell lg)
  js_run [M_ApiKeyBase.f4, Heap.get?_eq, getIn_push, Objs.size_push, emptyArr, loggerCell, tdzCell, arg]

theorem spec_variant : Spec M_ApiKeyVariant.f4 loggerCell tdzCell := by
  intro lk c a lg E h hw ha
  rw [Heap.get?_eq] at ha
  have := lt_of_getIn hw ha
  have h1 : (a : Nat) ≠ treeBase + h.tree.size := Nat.ne_of_lt this
  have h2 : (a : Nat) ≠ treeBase + (h.tree.size + 1) := by
    rw [← Nat.add_assoc]; exact Nat.ne_of_lt (Nat.lt_succ_of_lt this)
  have hw1 := Objs.wf_push hw (loggerCell lg)
  js_run [M_ApiKeyVariant.f4, Heap.get?_eq, getIn_push, Objs.size_push, emptyArr, loggerCell, tdzCell, arg]

/-! ## The caller, linked to any `verifyApiKey` that meets the spec -/

/-- websocketOrigin linked to a callee `g` at function id 100 (its import cell holds a closure of
it): one unit of fuel per call, as a linked program's dispatch. `g` gets a link of its own. -/
def dispatchG (g : Link → Val → Array Val → Array Val → JS Val) : Nat → Array Val → Dispatch
  | 0, _ => fun _ _ _ _ => throw .fuel
  | fuel + 1, mod => fun fid this cap args => do
    tick
    if fid = 100 then g ⟨dispatchG g fuel mod, #[], 100⟩ this cap args
    else M_websocketOrigin.dispatchL ⟨dispatchG g fuel mod, mod, 0⟩ fid this cap args

def initG (g : Link → Val → Array Val → Array Val → JS Val) (fuel : Nat) : JS (Array Val) := do
  let own ← ownCells M_websocketOrigin.tdz
  let api ← cellNew (← newClosure 100 #[])
  let mod := own.push api
  let lk : Link := ⟨dispatchG g fuel mod, mod, 0⟩
  M_websocketOrigin.instantiate lk
  M_websocketOrigin.body lk
  return mod

/-- WsProof's world without `verifyApiKey` (the callee is linked now): a logger that does
nothing, and a `done` that ends the run with what it was told. -/
def EL : Ext := fun name _this args h =>
  if name == "log.info" then (.ok .undef, h)
  else if name == "done" then
    match args[0]? with
    | some (Val.bool true) => (.error (.throw (.str (Str.ofString "accepted"))), h)
    | _ => (.error (.throw (.str (Str.ofString "refused"))), h)
  else (.error (.unsup name), h)

/-- WsProof's `scenario` in the linked program. -/
def scenarioG (g : Link → Val → Array Val → Array Val → JS Val) (s : Str) : JS Val := do
  let mod ← initG g 1000
  let d := dispatchG g 1000 mod
  let v ← callValP d (← cellGet (mod[0]!)) .undef #[.undef, ← newArray #[], .ext "log"]
  let hd ← newObject #[(Str.ofString "origin", .str s)]
  let rq ← newObject #[(Str.ofString "headers", hd)]
  let info ← newObject #[(Str.ofString "req", rq)]
  callValP d v .undef #[info, .ext "done"]

def outcomeG (g : Link → Val → Array Val → Array Val → JS Val) (s : Str) : String :=
  match (runWith EL { steps := 100000 } (scenarioG g s)).1 with
  | .error (.throw (.str r)) => r.toString
  | .error (.unsup w) => s!"unsup {w}"
  | .error .fuel => "fuel"
  | .error (.throw _) => "threw"
  | .ok _ => "returned"

#eval [outcomeG M_ApiKeyBase.f4 (Str.ofString "https://evil.example"), outcomeG M_ApiKeyVariant.f4 (Str.ofString "")]

/-- The caller half, proved once: for every callee meeting the spec, whatever the two objects it
appends (`J1`, `J2` arbitrary, so the caller never reads them), a gateway without --cors or a key
accepts every web page origin. -/
theorem linked_accepts (g : Link → Val → Array Val → Array Val → JS Val) (J1 : Val → Obj) (J2 : Obj)
    (hg : Spec g J1 J2) (s : Str) : outcomeG g s = "accepted" := by
  simp only [outcomeG, runWith_eq]
  js_run [EL, Heap.get?_eq, getIn_push, Objs.wf_push, Objs.size_push, emptyArr]

/-- WsProof's `scenarioW` (any `--cors`, any upgrade headers) in the linked program. -/
def scenarioWG (g : Link → Val → Array Val → Array Val → JS Val) (cors : JS Val) (hdrs : Array (Key × Val)) : JS Val := do
  let mod ← initG g 1000
  let d := dispatchG g 1000 mod
  let c ← cors
  let v ← callValP d (← cellGet (mod[0]!)) .undef #[c, ← newArray #[], .ext "log"]
  let hd ← newObject hdrs
  let rq ← newObject #[(Str.ofString "headers", hd)]
  let info ← newObject #[(Str.ofString "req", rq)]
  callValP d v .undef #[info, .ext "done"]

def outcomeWG (g : Link → Val → Array Val → Array Val → JS Val) (cors : JS Val) (hdrs : Array (Key × Val)) : String :=
  match (runWith EL { steps := 100000 } (scenarioWG g cors hdrs)).1 with
  | .error (.throw (.str r)) => r.toString
  | .error (.unsup w) => s!"unsup {w}"
  | .error .fuel => "fuel"
  | .error (.throw _) => "threw"
  | .ok _ => "returned"

def listedG : JS Val := newArray #[.str (Str.ofString "https://a.example")]

theorem linked_listed_refuses_others (g : Link → Val → Array Val → Array Val → JS Val) (J1 : Val → Obj)
    (J2 : Obj) (hg : Spec g J1 J2) (s : Str) (h : s ≠ Str.ofString "https://a.example") :
    outcomeWG g listedG #[(Str.ofString "origin", .str s)] = "refused" := by
  have h' : Str.ofString "https://a.example" ≠ s := fun e => h e.symm
  simp only [outcomeWG, runWith_eq]
  js_run [EL, listedG, Heap.get?_eq, getIn_push, Objs.wf_push, Objs.size_push, emptyArr]

theorem linked_no_origin_accepts (g : Link → Val → Array Val → Array Val → JS Val) (J1 : Val → Obj)
    (J2 : Obj) (hg : Spec g J1 J2) :
    ∀ cors ∈ [pure .undef, pure (.bool true), listedG], outcomeWG g cors #[] = "accepted" := by
  simp only [List.mem_cons, List.mem_nil_iff, or_false, forall_eq_or_imp, forall_eq]
  refine ⟨?_, ?_, ?_⟩ <;> (simp only [outcomeWG, runWith_eq]; js_run [EL, listedG, Heap.get?_eq, getIn_push, Objs.wf_push, Objs.size_push, emptyArr])

/-! ## End to end: the linked program with apiKey.ts's own `verifyApiKey` -/

theorem e2e_base (s : Str) : outcomeG M_ApiKeyBase.f4 s = "accepted" :=
  linked_accepts _ _ _ spec_base s

theorem e2e_variant (s : Str) : outcomeG M_ApiKeyVariant.f4 s = "accepted" :=
  linked_accepts _ _ _ spec_variant s

/-- For comparison: the same statement proved in one piece (the caller's run with the callee's
code inlined), as plain dependency hashing would re-prove it after any change to apiKey.ts. -/
theorem e2e_base_whole (s : Str) : outcomeG M_ApiKeyBase.f4 s = "accepted" := by
  simp only [outcomeG, runWith_eq]
  js_run [EL, M_ApiKeyBase.f4]

theorem e2e_variant_listed (s : Str) (h : s ≠ Str.ofString "https://a.example") :
    outcomeWG M_ApiKeyVariant.f4 listedG #[(Str.ofString "origin", .str s)] = "refused" :=
  linked_listed_refuses_others _ _ _ spec_variant s h

#print axioms e2e_base
#print axioms e2e_variant
