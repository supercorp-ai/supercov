import Std.Data.HashMap
import JsLean.Deep.Eval
/-!
# A linked program as data

What `Program.lean` (the linker's output) defines per program, as functions of the program's IR:
dispatch by program-wide function id, module instantiation and evaluation, spawned instances,
exports. The definitions follow the generated ones line by line, so a program behaves the same
whichever embedding runs it.
-/
namespace JsLean.Deep

/-- A program with its modules, ready to run. -/
structure Loaded where
  prog : Program
  mods : Array Module
  /-- Per module: the number of functions (`fns.size`). -/
  sizes : Array Nat
  deriving Inhabited

namespace Loaded

def tdzs (L : Loaded) : Array (Array Bool) := L.mods.map (·.tdz)

/-- The module owning program function `g` (instance 0 numbering) and its local id. -/
def owner (L : Loaded) (g : Nat) : Option (Nat × Nat) := Id.run do
  -- The last module whose functions start at or before `g` and that has functions.
  let bases := L.prog.bases
  let mut lo := 0
  let mut hi := bases.size
  -- Binary search for the last k with bases[k] ≤ g.
  for _ in [0:64] do
    if lo + 1 ≥ hi then break
    let mid := (lo + hi) / 2
    if bases[mid]!.ble g then lo := mid else hi := mid
  -- Several modules can share a base (those without functions): take the one that has `g`.
  let mut k := lo
  for _ in [0:bases.size] do
    if g < bases[k]! + L.sizes[k]! then return some (k, g - bases[k]!)
    if k == 0 then return none
    k := k - 1
  return none
where Nat.ble (a b : Nat) : Bool := a ≤ b

def arityOf (L : Loaded) (gfid : Nat) : Nat :=
  match L.owner (gfid % L.prog.progSize) with
  | some (k, f) => (L.mods[k]!.arities[f]?).getD 0
  | none => 0

/-- A function's `name` (`?`: not decided by the source). -/
def nameOf (L : Loaded) (gfid : Nat) : String :=
  match L.owner (gfid % L.prog.progSize) with
  | some (k, f) => (L.mods[k]!.names[f]?).getD "?"
  | none => "?"

def moduleIndex (L : Loaded) (path : String) : Option Nat := L.prog.paths.findIdx? (· == path)

def linkOf (L : Loaded) (pd : Dispatch) (mods : Array (Array Val)) (v : Nat) : Link :=
  let n := L.prog.moduleCount
  let inst := v / n
  ⟨pd, mods[v]!, inst * L.prog.progSize + L.prog.bases[v % n]!⟩

/-- Run module definition `i` of module copy `v` (instantiate, module code). -/
def runModuleDef (L : Loaded) (fuel : Nat) (pd : Dispatch) (v : Nat) (sel : Module → Option Nat) :
    JS Unit := do
  let mods := (← get).modules
  let M := L.mods[v % L.prog.moduleCount]!
  match sel M with
  | none => pure ()
  | some i => discard (runDef M fuel i #[.link (L.linkOf pd mods v)])

def instantiateOneD (L : Loaded) (fuel : Nat) (pd : Dispatch) (v : Nat) : JS Unit :=
  L.runModuleDef fuel pd v (·.instantiate)

def runBodyD (L : Loaded) (fuel : Nat) (pd : Dispatch) (v : Nat) : JS Unit := do
  if reachOn then reachInit ((L.prog.paths[v % L.prog.moduleCount]?).getD "?")
  L.runModuleDef fuel pd v (·.body)

/-- Start a fresh instance of the program at the module `args[0]` names (`Program.spawnD`). -/
def spawnD (L : Loaded) (fuel : Nat) (pd : Dispatch) (args : Array Val) : JS Val := do
  let path := (← toStr (arg args 0)).toString
  if args.size < 2 then return .bool (L.moduleIndex path).isSome
  let some mi := L.moduleIndex path | unsup s!"spawn of a module not in the program: {path}"
  let n := L.prog.moduleCount
  let inst := max 1 (((← get).modules.size + n - 1) / n)
  let vmap := fun k => if L.prog.shared[k]?.getD true then k else inst * n + k
  modify fun h => { h with globals := h.globals.push (s!"process@{inst}", arg args 1) }
  let outer := (← get).inst
  modify fun h => { h with inst := inst }
  for v in ← linkModules L.tdzs L.prog.bindings L.prog.namespaces L.prog.requests (vmap mi)
      Node.platformValue? vmap do
    L.instantiateOneD fuel pd v
  evaluateModules L.prog.requests (L.runBodyD fuel pd) (vmap mi) vmap
  modify fun h => { h with inst := outer }
  return .num inst.toFloat

/-! ## A function-level profile (`JSLEAN_PROFILE` set): real time per translated function, for
finding what a run spends its time on. Not part of any run's meaning: each hook is `pure ()` to it. -/

initialize profOn : Bool ← return (← IO.getEnv "JSLEAN_PROFILE").isSome
/-- The calls running: function (instance-0 id), start (ns), time spent in its callees (ns). -/
initialize profStack : IO.Ref (Array (Nat × Nat × Nat)) ← IO.mkRef #[]
/-- Per function: calls, inclusive ns, self ns. -/
initialize profTable : IO.Ref (Std.HashMap Nat (Nat × Nat × Nat)) ← IO.mkRef {}

@[noinline] unsafe def profEnterImpl (g : Nat) : JS Unit := do
  if profOn then
    let n := unsafeBaseIO do
      let t ← IO.monoNanosNow
      let st ← profStack.swap #[]
      profStack.set (st.push (g, t, 0))
      return if g == 0x1000000000000000000 then t + 1 else t
    if n == 0xFFFFFFFFFFFFFFFFFF then throw .fuel

@[noinline] unsafe def profExitImpl (g : Nat) : JS Unit := do
  if profOn then
    let n := unsafeBaseIO do
      let t ← IO.monoNanosNow
      let st ← profStack.swap #[]
      match st.back? with
      | none => profStack.set st; return t
      | some (g', t0, child) =>
        let st := st.pop
        let incl := t - t0
        let st := match st.back? with
          | some (pg, pt, pc) => st.pop.push (pg, pt, pc + incl)
          | none => st
        profStack.set st
        let m ← profTable.swap {}
        let (c, i, s) := m.getD g' (0, 0, 0)
        profTable.set (m.insert g' (c + 1, i + incl, s + (incl - child)))
        return if g == 0x1000000000000000000 then t + 1 else t
    if n == 0xFFFFFFFFFFFFFFFFFF then throw .fuel

@[implemented_by profEnterImpl] def profEnter (_g : Nat) : JS Unit := pure ()
@[implemented_by profExitImpl] def profExit (_g : Nat) : JS Unit := pure ()

/-- Write the profile (function, module, calls, inclusive ms, self ms; by self time) to `path`. -/
def profDump (L : Loaded) (path : String) : IO Unit := do
  unless profOn do return
  let rows := (← profTable.get).toArray.qsort (fun a b => a.2.2.2 > b.2.2.2)
  let mut out := "self_ms\tincl_ms\tcalls\tfunction\tmodule\n"
  for (g, c, i, s) in rows do
    let m := match L.owner g with | some (k, _) => (L.prog.paths[k]?).getD "?" | none => "?"
    out := out ++ s!"{s / 1000000}\t{i / 1000000}\t{c}\t{L.nameOf g}#{g}\t{m}\n"
  IO.FS.writeFile path out

/-- Every module's functions by program-wide id; one unit of fuel per call (`Program.progDispatch`).
`efuel` bounds the evaluator's recursion on a function's syntax. -/
def progDispatch (L : Loaded) (efuel : Nat) : Nat → Dispatch
  | 0 => fun _ _ _ _ => throw .fuel
  | fuel + 1 => fun gfid this cap args => do
    tick
    if gfid == spawnFid then return ← L.spawnD efuel (progDispatch L efuel fuel) args
    if gfid == arityFid then return .num (Float.ofNat (L.arityOf (fidArg args)))
    if gfid == nameFid then
      let n := L.nameOf (fidArg args)
      if n == "?" then unsup "the name of a function the source does not name statically"
      return .str (Str.ofString n)
    let mods := (← get).modules
    let outer := (← get).running
    let outerInst := (← get).inst
    let n := L.prog.moduleCount
    let inst := gfid / L.prog.progSize
    let g := gfid % L.prog.progSize
    modify fun h => { h with running := gfid }
    if profOn then profEnter g
    if reachOn then reachFn g
    let r ← tryCatch (withCallDepth do
      match L.owner g with
      | none => unsup "untranslated function"
      | some (k, f) =>
        let M := L.mods[k]!
        let shared := L.prog.shared[k]?.getD false
        let lk : Link := if shared then ⟨progDispatch L efuel fuel, mods[k]!, L.prog.bases[k]!⟩
          else ⟨progDispatch L efuel fuel, mods[inst * n + k]!, inst * L.prog.progSize + L.prog.bases[k]!⟩
        if !shared then modify fun h => { h with inst := inst }
        match M.fns[f]? with
        | none | some 0 => unsup "untranslated function"
        | some (i + 1) => do
          match ← runDef M efuel i #[.link lk, .val this, .vals cap, .vals args] with
          | .val v => pure v
          | _ => bad "a function returned a non-value"
      ) fun e => do
        if profOn then profExit g
        if e matches .throw _ then modify fun h => { h with running := outer, inst := outerInst }
        throw e
    if profOn then profExit g
    modify fun h => { h with running := outer, inst := outerInst }
    return r

def link (L : Loaded) (efuel fuel : Nat) (mi : Nat) : JS Unit := do
  for k in ← linkModules L.tdzs L.prog.bindings L.prog.namespaces L.prog.requests mi
      Node.platformValue? do
    L.instantiateOneD efuel (L.progDispatch efuel fuel) k

def evaluate (L : Loaded) (efuel fuel : Nat) (mi : Nat) : JS Unit := do
  L.link efuel fuel mi
  evaluateModules L.prog.requests (L.runBodyD efuel (L.progDispatch efuel fuel)) mi

def callExport (L : Loaded) (efuel fuel : Nat) (path name : String) (this : Val) (args : Array Val) :
    JS Val := do
  let some mi := L.moduleIndex path | unsup s!"no module {path}"
  L.evaluate efuel fuel mi
  let some (k, s) := ((L.prog.exportTable[mi]?).getD #[]).toList.lookup name
    | unsup s!"no export {name} in {path}"
  callVal (L.progDispatch efuel fuel) (← cellGet (((← get).modules[k]!)[s]!)) this args

/-- A module-level function of the module at `path` (`Program.functionValue`). -/
def functionValue (L : Loaded) (efuel fuel : Nat) (path : String) (fid : Nat) : JS Val := do
  let some mi := L.moduleIndex path | unsup s!"no module {path}"
  L.evaluate efuel fuel mi
  let M := L.mods[mi]!
  match M.functionValue.find? (·.1 == fid) with
  | none => unsup "not a module-level function"
  | some (_, e) =>
    match ← (evalSync M efuel e).run' #[.vals (((← get).modules[mi]?).getD #[])] with
    | .val v => pure v
    | _ => bad "functionValue"

end Loaded

/-- A module run on its own (the generated `localDispatch`): its functions call each other with
one unit of fuel per call. -/
def localDispatch (M : Module) (efuel : Nat) : Nat → Array Val → Dispatch
  | 0, _ => fun _ _ _ _ => throw .fuel
  | fuel + 1, mod => fun fid this cap args => do
    tick
    match M.fns[fid]? with
    | some (i + 1) =>
      let lk : Link := ⟨localDispatch M efuel fuel mod, mod, 0⟩
      match ← runDef M efuel i #[.link lk, .val this, .vals cap, .vals args] with
      | .val v => pure v
      | _ => bad "a function returned a non-value"
    | _ => unsup "untranslated function"

/-- The module run on its own (the generated `init`): cells, function declarations, module code. -/
def initModule (M : Module) (efuel fuel : Nat) : JS (Array Val) := do
  let mod ← standaloneCells M.tdz M.importNames M.importCanon Node.platformValue?
  let lk : Link := ⟨localDispatch M efuel fuel mod, mod, 0⟩
  if let some i := M.instantiate then discard (runDef M efuel i #[.link lk])
  if let some i := M.body then discard (runDef M efuel i #[.link lk])
  return mod

/-- Load a program from its IR and its modules' IR (in `Program.modules` order). -/
def Loaded.ofIR (prog : Program) (mods : Array Module) : Loaded :=
  { prog, mods, sizes := mods.map fun m => max m.arities.size m.fns.size }

end JsLean.Deep

namespace JsLean.Deep

end JsLean.Deep
