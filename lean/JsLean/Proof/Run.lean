import JsLean
/-!
# Running `JS` symbolically: the monad laws as rewrite rules

`run m E h` is what `m` does from heap `h` with untranslated calls answered by `E`. A step of a
translated program rewrites `run (x >>= f) E h` to `bindRes (run x E h) f E`; once `run x E h`
is a result `((.ok a, h'), #[])`, `bindRes_ok` continues with `run (f a) E h'`.
-/
namespace JsLean.Proof

abbrev Res (α : Type) := (Except Abrupt α × Heap) × Array Coro

def run (m : JS α) (E : Ext) (h : Heap) : Res α := m E h

/-- Sequencing of results, exactly as `JS`'s bind (an exception skips the continuation; parked
coroutines are concatenated). -/
def bindRes (r : Res α) (f : α → JS β) (E : Ext) : Res β :=
  let q : Res β := (ExceptT.bindCont (fun a => f a E) r.1.1 : StateT Heap LogM (Except Abrupt β)) r.1.2
  (q.1, if r.2.isEmpty then q.2 else if q.2.isEmpty then r.2 else r.2 ++ q.2)

theorem logBind (x : LogM α) (g : α → LogM β) : (bind x g : LogM β) =
    (((g (x : α × Array Coro).1 : β × Array Coro)).1,
      if (x : α × Array Coro).2.isEmpty then (g (x : α × Array Coro).1 : β × Array Coro).2
      else if (g (x : α × Array Coro).1 : β × Array Coro).2.isEmpty then (x : α × Array Coro).2
      else (x : α × Array Coro).2 ++ (g (x : α × Array Coro).1 : β × Array Coro).2) := rfl

theorem logCat (l1 l2 : Array Coro) :
    (if l1.isEmpty then l2 else if l2.isEmpty then l1 else l1 ++ l2) = l1 ++ l2 := by
  by_cases h1 : l1.isEmpty <;> by_cases h2 : l2.isEmpty <;> simp_all

theorem logCat3 (a b c : Array Coro) :
    (if (a ++ b).isEmpty then c else if c.isEmpty then a ++ b else a ++ (b ++ c)) = a ++ (b ++ c) := by
  by_cases h1 : (a ++ b).isEmpty <;> by_cases h2 : c.isEmpty <;> simp_all

/-- The coroutine log is a lawful monad (its `isEmpty` tests only avoid copying), so `JS` is one:
the library lemmas about `mapM`, `forIn`, … apply to translated code. -/
instance : LawfulMonad LogM := LawfulMonad.mk'
  (id_map := fun x => by
    show bind x (fun a => (pure (id a) : LogM _)) = x
    rw [logBind, logCat]; simp [pure]; rfl)
  (pure_bind := fun a f => by
    rw [logBind, logCat]; simp [pure]; rfl)
  (bind_assoc := fun x f g => by
    rw [logBind, logBind, logBind, logBind]; simp only [logCat, Array.append_assoc, logCat3]; rfl)

instance : LawfulMonad JS := inferInstanceAs (LawfulMonad (ReaderT Ext (ExceptT Abrupt (StateT Heap LogM))))

@[simp] theorem run_pure (a : α) (E : Ext) (h : Heap) : run (pure a : JS α) E h = ((.ok a, h), #[]) := rfl

@[simp] theorem run_bind (m : JS α) (f : α → JS β) (E : Ext) (h : Heap) :
    run (m >>= f) E h = bindRes (run m E h) f E := by
  simp only [run, bindRes]
  show (StateT.bind (m E) (fun x => ExceptT.bindCont (fun a => f a E) x)) h = _
  simp only [StateT.bind]
  rw [logBind]; rfl

/-- Simp rewrites only the first step of a sequence: the continuation is simplified once the run
reaches it (with its argument known), never ahead of time. -/
@[congr] theorem bindRes_congr (r r' : Res α) (f : α → JS β) (E : Ext) (h : r = r') :
    bindRes r f E = bindRes r' f E := h ▸ rfl

/-- Likewise inside a program: in `m >>= f` only `m` is simplified. -/
@[congr] theorem bind_congr_left (m m' : JS α) (f : α → JS β) (h : m = m') : m >>= f = m' >>= f := h ▸ rfl

@[simp] theorem bindRes_ok (a : α) (h : Heap) (f : α → JS β) (E : Ext) :
    bindRes ((.ok a, h), #[]) f E = run (f a) E h := by
  simp [bindRes, ExceptT.bindCont]; rfl

@[simp] theorem bindRes_error (e : Abrupt) (h : Heap) (f : α → JS β) (E : Ext) :
    bindRes ((.error e, h), (#[] : Array Coro)) f E = ((.error e, h), #[]) := rfl

@[simp] theorem run_map (g : α → β) (m : JS α) (E : Ext) (h : Heap) :
    run (g <$> m) E h = bindRes (run m E h) (fun a => pure (g a)) E := by
  simp only [run, bindRes]
  show (StateT.bind (m E) (fun x => ExceptT.bindCont (fun a => pure (g a)) x)) h = _
  simp only [StateT.bind]
  rw [logBind]; rfl

@[simp] theorem run_seqRight (m : JS α) (m' : JS β) (E : Ext) (h : Heap) :
    run (m *> m') E h = bindRes (run m E h) (fun _ => m') E := by
  simp only [run, bindRes]
  show (StateT.bind (m E) (fun x => ExceptT.bindCont (fun _ => m' E) x)) h = _
  simp only [StateT.bind]
  rw [logBind]; rfl

@[simp] theorem run_discard (m : JS α) (E : Ext) (h : Heap) :
    run (discard m) E h = bindRes (run m E h) (fun _ => pure ()) E := by
  simp only [run, bindRes]
  show (StateT.bind (m E) (fun x => ExceptT.bindCont (fun _ => pure ()) x)) h = _
  simp only [StateT.bind]
  rw [logBind]; rfl

@[simp] theorem run_traceCall (g : Nat) (E : Ext) (h : Heap) :
    run (traceCall g) E h = ((.ok (), h), #[]) := rfl
@[simp] theorem run_get (E : Ext) (h : Heap) : run (get : JS Heap) E h = ((.ok h, h), #[]) := rfl
@[simp] theorem run_getThe (E : Ext) (h : Heap) : run (getThe Heap : JS Heap) E h = ((.ok h, h), #[]) := rfl
@[simp] theorem run_set (h' : Heap) (E : Ext) (h : Heap) : run (set h' : JS Unit) E h = ((.ok (), h'), #[]) := rfl
@[simp] theorem run_modify (f : Heap → Heap) (E : Ext) (h : Heap) :
    run (modify f : JS Unit) E h = ((.ok (), f h), #[]) := rfl
@[simp] theorem run_read (E : Ext) (h : Heap) : run (read : JS Ext) E h = ((.ok E, h), #[]) := rfl
@[simp] theorem run_throw (e : Abrupt) (E : Ext) (h : Heap) :
    run (throw e : JS α) E h = ((.error e, h), #[]) := rfl
@[simp] theorem run_throwThe (e : Abrupt) (E : Ext) (h : Heap) :
    run (throwThe Abrupt e : JS α) E h = ((.error e, h), #[]) := rfl

@[simp] theorem run_ite (c : Prop) [Decidable c] (a b : JS α) (E : Ext) (h : Heap) :
    run (if c then a else b) E h = if c then run a E h else run b E h := by
  split <;> rfl

@[simp] theorem run_dite (c : Prop) [Decidable c] (a : c → JS α) (b : ¬c → JS α) (E : Ext) (h : Heap) :
    run (if hc : c then a hc else b hc) E h = if hc : c then run (a hc) E h else run (b hc) E h := by
  split <;> rfl

/-- A `try`: the result of the protected part, or (on an abrupt completion) the handler run
from the heap it left. -/
def catchRes (r : Res α) (hdl : Abrupt → JS α) (E : Ext) : Res α :=
  match r.1.1 with
  | .ok _ => r
  | .error e =>
    let q := run (hdl e) E r.1.2
    (q.1, if r.2.isEmpty then q.2 else if q.2.isEmpty then r.2 else r.2 ++ q.2)

theorem run_tryCatch (m : JS α) (hdl : Abrupt → JS α) (E : Ext) (h : Heap) :
    run (tryCatchThe Abrupt m hdl) E h = catchRes (run m E h) hdl E := by
  simp only [run, catchRes]
  simp only [tryCatchThe, MonadExceptOf.tryCatch]
  unfold instMonadExceptOfAbruptJS._aux_3
  simp only [tryCatchThe, MonadExceptOf.tryCatch, ExceptT.tryCatch, ExceptT.mk, StateT.bind, bind]
  split
  next a l1 heq =>
    obtain ⟨r, h'⟩ := a
    simp only [heq]
    cases r
    · simp only
      split
      next b l2 heq2 => simp [heq2]
    · simp [pure, StateT.pure, logCat]

@[congr] theorem catchRes_congr (r r' : Res α) (hdl : Abrupt → JS α) (E : Ext) (h : r = r') :
    catchRes r hdl E = catchRes r' hdl E := h ▸ rfl

@[simp] theorem catchRes_ok (a : α) (h : Heap) (l : Array Coro) (hdl : Abrupt → JS α) (E : Ext) :
    catchRes ((.ok a, h), l) hdl E = ((.ok a, h), l) := rfl

@[simp] theorem catchRes_error (e : Abrupt) (h : Heap) (hdl : Abrupt → JS α) (E : Ext) :
    catchRes ((.error e, h), (#[] : Array Coro)) hdl E = run (hdl e) E h := by
  simp [catchRes]

/-- `capture m`'s result: `m`'s outcome and the coroutines it parked, as a value. -/
def capRes (r : Res α) : Res (Except Abrupt α × Array Coro) := ((.ok (r.1.1, r.2), r.1.2), #[])

theorem run_capture (m : JS α) (E : Ext) (h : Heap) : run (capture m) E h = capRes (run m E h) := by
  simp only [run, capRes, capture]
  split
  next r h' l heq => simp [heq]

@[congr] theorem capRes_congr (r r' : Res α) (h : r = r') : capRes r = capRes r' := h ▸ rfl

@[simp] theorem capRes_result (x : Except Abrupt α) (h : Heap) (l : Array Coro) :
    capRes ((x, h), l) = ((.ok (x, l), h), #[]) := rfl

/-- `runWith`, the entry point of evaluations, is `run` from a heap. -/
theorem runWith_eq (E : Ext) (h : Heap) (m : JS α) : runWith E h m = (run m E h).1 := rfl

end JsLean.Proof
