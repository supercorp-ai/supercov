import Lean
import JsLean
open JsLean JsLean.Deep
namespace DeepRelay
def relayIR : Deep.Module := {
  name := "M_src_lib_relayClientMessage"
  defs := #[{ name := "f0", params := 4, slots := 16, body := (Expr.async (Expr.block #[(Stmt.bind (some 4) (Expr.op Op.linkD #[(Expr.var 0)])), (Stmt.bind (some 5) (Expr.op Op.linkMod #[(Expr.var 0)])), (Stmt.bind (some 6) (Expr.op Op.arg #[(Expr.var 3), (Expr.lit (DV.nat 0))])), (Stmt.bind (some 7) (Expr.op Op.builtinGetP #[(Expr.var 4), (Expr.var 6), (Expr.lit (DV.str "message"))])), (Stmt.bind (some 8) (Expr.op Op.builtinGetP #[(Expr.var 4), (Expr.var 6), (Expr.lit (DV.str "send"))])), (Stmt.bind (some 9) (Expr.op Op.builtinGetP #[(Expr.var 4), (Expr.var 6), (Expr.lit (DV.str "label"))])), (Stmt.bind (some 10) (Expr.op Op.builtinGetP #[(Expr.var 4), (Expr.var 6), (Expr.lit (DV.str "logger"))])), (Stmt.bind (some 11) (Expr.liftJS (Expr.block #[(Stmt.ite (Expr.op Op.truthy #[(Expr.block #[(Stmt.expr (Expr.op Op.hasIn #[(Expr.lit (DV.val (Val.str (Str.ofString "method")))), (Expr.var 7)]))])]) #[(Stmt.expr (Expr.block #[(Stmt.expr (Expr.op Op.builtinGetP #[(Expr.var 4), (Expr.var 7), (Expr.lit (DV.str "method"))]))]))] #[(Stmt.expr (Expr.lit (DV.val Val.undef)))])]))), (Stmt.ite (Expr.op Op.truthy #[(Expr.liftJS (Expr.block #[(Stmt.expr (Expr.op Op.seqP #[(Expr.var 11), (Expr.lit (DV.val (Val.str (Str.ofString "notifications/initialized"))))]))]))]) #[(Stmt.expr (Expr.op Op.discard #[(Expr.liftJS (Expr.block #[(Stmt.expr (Expr.op Op.callMethodP #[(Expr.var 4), (Expr.var 10), (Expr.lit (DV.str "info")), (Expr.arr #[(Expr.block #[(Stmt.expr (Expr.op Op.valStr #[(Expr.op Op.append #[(Expr.op Op.append #[(Expr.lit (DV.jstr (Str.ofString "Client initialized; "))), (Expr.op Op.toStrP #[(Expr.var 9)])]), (Expr.lit (DV.jstr (Str.ofString " handshake already sent one")))])]))])])]))]))])), (Stmt.ret (Expr.lit (DV.val Val.undef)))] #[]), (Stmt.ite (Expr.op Op.truthy #[(Expr.liftJS (Expr.block #[(Stmt.expr (Expr.op Op.valBool #[(Expr.op Op.not #[(Expr.op Op.truthy #[(Expr.var 8)])])]))]))]) #[(Stmt.expr (Expr.op Op.discard #[(Expr.liftJS (Expr.block #[(Stmt.expr (Expr.op Op.callMethodP #[(Expr.var 4), (Expr.var 10), (Expr.lit (DV.str "error")), (Expr.op Op.append #[(Expr.arr #[(Expr.block #[(Stmt.expr (Expr.op Op.valStr #[(Expr.op Op.append #[(Expr.op Op.append #[(Expr.lit (DV.jstr (Str.ofString "Dropped a client message sent before "))), (Expr.op Op.toStrP #[(Expr.var 9)])]), (Expr.lit (DV.jstr (Str.ofString " connected:")))])]))])]), (Expr.arr #[(Expr.var 7)])])]))]))])), (Stmt.ret (Expr.lit (DV.val Val.undef)))] #[]), (Stmt.expr (Expr.op Op.discard #[(Expr.liftJS (Expr.block #[(Stmt.expr (Expr.op Op.callMethodP #[(Expr.var 4), (Expr.var 10), (Expr.lit (DV.str "info")), (Expr.op Op.append #[(Expr.arr #[(Expr.block #[(Stmt.expr (Expr.op Op.valStr #[(Expr.op Op.append #[(Expr.op Op.append #[(Expr.lit (DV.jstr (Str.ofString "Stdio → "))), (Expr.op Op.toStrP #[(Expr.var 9)])]), (Expr.lit (DV.jstr (Str.ofString ":")))])]))])]), (Expr.arr #[(Expr.var 7)])])]))]))])), (Stmt.tryC #[(Stmt.expr (Expr.op Op.discard #[(Expr.block #[(Stmt.expr (Expr.op Op.awaitV #[(Expr.liftJS (Expr.block #[(Stmt.expr (Expr.op Op.callValP #[(Expr.var 4), (Expr.var 8), (Expr.lit (DV.val Val.undef)), (Expr.arr #[(Expr.var 7)])]))]))]))])]))] (some (12, #[(Stmt.mtch (Expr.var 12) #[((Pat.ctor "throw" #[(Pat.var 13)]), #[(Stmt.bind (some 14) (Expr.var 13)), (Stmt.expr (Expr.op Op.discard #[(Expr.liftJS (Expr.block #[(Stmt.expr (Expr.op Op.callMethodP #[(Expr.var 4), (Expr.var 10), (Expr.lit (DV.str "error")), (Expr.op Op.append #[(Expr.arr #[(Expr.block #[(Stmt.expr (Expr.op Op.valStr #[(Expr.op Op.append #[(Expr.op Op.append #[(Expr.lit (DV.jstr (Str.ofString "Could not relay a client message to "))), (Expr.op Op.toStrP #[(Expr.var 9)])]), (Expr.lit (DV.jstr (Str.ofString ":")))])]))])]), (Expr.arr #[(Expr.var 14)])])]))]))]))]), ((Pat.var 15), #[(Stmt.expr (Expr.op Op.throwAbrupt #[(Expr.var 15)]))])])])) none), (Stmt.ret (Expr.lit (DV.val Val.undef)))])) }, { name := "instantiate", params := 1, slots := 2, body := (Expr.block #[(Stmt.bind (some 1) (Expr.op Op.linkMod #[(Expr.var 0)])), (Stmt.expr (Expr.op Op.cellSet #[(Expr.op Op.idxBang #[(Expr.var 1), (Expr.lit (DV.nat 0))]), (Expr.op Op.newClosure #[(Expr.op Op.nadd #[(Expr.op Op.linkBase #[(Expr.var 0)]), (Expr.lit (DV.nat 0))]), (Expr.arr #[])])])), (Stmt.expr (Expr.lit DV.unit))]) }, { name := "body0", params := 1, slots := 5, body := (Expr.block #[(Stmt.bind (some 1) (Expr.op Op.linkD #[(Expr.var 0)])), (Stmt.bind (some 2) (Expr.op Op.linkMod #[(Expr.var 0)])), (Stmt.bind (some 3) (Expr.lit (DV.val Val.undef))), (Stmt.bind (some 4) (Expr.arr #[])), (Stmt.expr (Expr.lit DV.unit))]) }, { name := "body", params := 1, slots := 1, body := (Expr.block #[(Stmt.expr (Expr.call 2 #[(Expr.var 0)]))]) }]
  fns := #[1, 0]
  arities := #[1, 1]
  tdz := #[false]
  importNames := #["../types.js#Logger"]
  importCanon := #["../types.js#Logger"]
  instantiate := (some 1)
  body := (some 3)
  functionValue := #[(0, (Expr.op Op.cellGet #[(Expr.op Op.idxBang #[(Expr.var 0), (Expr.lit (DV.nat 0))])]))]
  exports := #[("relayClientMessage", true, 0)]
  functions := #[("relayClientMessage", 18, 0)]
  names := #["relayClientMessage", "?"] }

/-- The test's world: logger.info, logger.error and send record (name, first argument) in the
heap's globals, in call order; send resolves. -/
def E : Ext := fun name _this args h =>
  if name == "info" || name == "error" || name == "send" then
    (.ok .undef, { h with globals := h.globals.push (name, args[0]?.getD .undef) })
  else (.error (.unsup name), h)

/-- `relayClientMessage({message, send, label, logger})`. -/
def scenario (msg : JS Val) (label : Str) : JS Val := do
  let mod ← initModule relayIR 200 1000
  let d := localDispatch relayIR 200 1000 mod
  let logger ← newObject #[(Str.ofString "info", .ext "info"), (Str.ofString "error", .ext "error")]
  let m ← msg
  let a ← newObject #[(Str.ofString "message", m), (Str.ofString "send", .ext "send"),
    (Str.ofString "label", .str label), (Str.ofString "logger", logger)]
  callValP d (← cellGet (mod[0]!)) .undef #[a]

/-- What the run did: the recorded calls, first arguments as strings where they are strings. -/
def trace (msg : JS Val) (label : Str) : List (String × Option Str) :=
  match runWith E {} (scenario msg label) with
  | (.ok _, h) => h.globals.toList.map fun (n, v) => (n, match v with | .str s => some s | _ => none)
  | (.error (.unsup w), _) => [("unsup " ++ w, none)]
  | (.error _, _) => [("abrupt", none)]

def initialized : JS Val :=
  newObject #[(Str.ofString "jsonrpc", .str (Str.ofString "2.0")),
    (Str.ofString "method", .str (Str.ofString "notifications/initialized"))]

def cancelled : JS Val :=
  newObject #[(Str.ofString "jsonrpc", .str (Str.ofString "2.0")),
    (Str.ofString "method", .str (Str.ofString "notifications/cancelled"))]

#eval trace initialized (Str.ofString "SSE")
#eval trace cancelled (Str.ofString "Streamable HTTP")

/-- The test's instance (t0), by the kernel. -/
theorem t0 : trace initialized (Str.ofString "SSE") =
    [("info", some (Str.ofString "Client initialized; SSE handshake already sent one"))] := by
  decide +kernel

open Lean Elab Command Term Meta in
/-- `#kernel_rfl n : ∀ xs, lhs = rhs` adds theorem `n` with proof `fun xs => rfl`, checked by the
kernel's definitional equality alone. The elaborator's `rfl` gives up on the deep evaluator's run
with a variable in it; the kernel evaluates the run (the variable is carried along, unexamined). -/
elab "#kernel_rfl " n:ident " : " t:term : command => liftTermElabM do
  let ty ← instantiateMVars (← elabType t)
  let pf ← forallTelescope ty fun xs body => do
    mkLambdaFVars xs (← mkEqRefl (body.getArg! 1))
  addDecl (.thmDecl { name := (← getCurrNamespace) ++ n.getId, levelParams := [], type := ty, value := pf })

-- t0 for every label: the initialized notification is absorbed, logged once with the label.
#kernel_rfl t0_general : ∀ label : Str, trace initialized label =
    [("info", some (Str.ofString "Client initialized; " ++ label ++ Str.ofString " handshake already sent one"))]

-- t1 for every label: another notification is logged with the label, then sent.
#kernel_rfl t1_general : ∀ label : Str, trace cancelled label =
    [("info", some (Str.ofString "Stdio → " ++ label ++ Str.ofString ":")), ("send", none)]

#print axioms t0_general
#print axioms t1_general

end DeepRelay
