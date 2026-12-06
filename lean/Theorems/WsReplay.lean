import Theorems.WsBase
import Theorems.WsHead
/-! The parent's test-derived theorem "no --cors and no key accepts every origin", replayed at
supergateway 8b15183 (which added the browser checks). The scenario is a browser upgrade on
loopback: `Host: localhost:8000`, the socket's local address 127.0.0.1. -/
open JsLean

def E2 : Ext := fun name _this args h =>
  if name == "./apiKey.js#verifyApiKey" then (.ok .undef, h)
  else if name == "log.info" then (.ok .undef, h)
  else if name == "done" then
    match args[0]? with
    | some (Val.bool true) => (.error (.throw (.str (Str.ofString "accepted"))), h)
    | _ => (.error (.throw (.str (Str.ofString "refused"))), h)
  else (.error (.unsup name), h)

def request (s : Str) : JS Val := do
  let hd ← newObject #[(Str.ofString "origin", .str s), (Str.ofString "host", .str (Str.ofString "localhost:8000"))]
  let sock ← newObject #[(Str.ofString "localAddress", .str (Str.ofString "127.0.0.1"))]
  let rq ← newObject #[(Str.ofString "headers", hd), (Str.ofString "socket", sock)]
  newObject #[(Str.ofString "req", rq)]

def baseRun (s : Str) : JS Val := do
  let mod ← M_websocketOrigin.init 1000
  let d := M_websocketOrigin.dispatch 1000 mod
  let v ← callValP d (← cellGet (mod[0]!)) .undef #[.undef, ← newArray #[], .ext "log"]
  callValP d v .undef #[← request s, .ext "done"]

def headRun (s : Str) : JS Val := do
  let mod ← M_wsHead.init 1000
  let d := M_wsHead.dispatch 1000 mod
  let v ← callValP d (← cellGet (mod[3]!)) .undef #[.undef, ← newArray #[], .ext "log"]
  callValP d v .undef #[← request s, .ext "done"]

def show' (r : Except Abrupt Val × Heap) : String :=
  match r.1 with
  | .error (.throw (.str r)) => r.toString
  | .error (.unsup w) => s!"unsup {w}"
  | .error .fuel => "fuel"
  | .error (.throw _) => "threw"
  | .ok _ => "returned"

def origins : List String :=
  ["https://evil.example", "null", "", "http://localhost:3000", "http://127.0.0.1:9000", "chrome-extension://abc", "http://10.0.0.5"]

#eval origins.map fun o => (o, show' (runWith E2 {} (baseRun (Str.ofString o))), show' (runWith E2 {} (headRun (Str.ofString o))))

def runWith' (mk : Nat → JS (Array Val)) (disp : Nat → Array Val → Dispatch) (slot : Nat) (cors : JS Val) (hdrs : Array (Key × Val)) : JS Val := do
  let mod ← mk 1000
  let d := disp 1000 mod
  let c ← cors
  let v ← callValP d (← cellGet (mod[slot]!)) .undef #[c, ← newArray #[], .ext "log"]
  let hd ← newObject hdrs
  let sock ← newObject #[(Str.ofString "localAddress", .str (Str.ofString "127.0.0.1"))]
  let rq ← newObject #[(Str.ofString "headers", hd), (Str.ofString "socket", sock)]
  let info ← newObject #[(Str.ofString "req", rq)]
  callValP d v .undef #[info, .ext "done"]

def listed2 : JS Val := newArray #[.str (Str.ofString "https://a.example")]
def hdr (o : String) : Array (Key × Val) := #[(Str.ofString "origin", .str (Str.ofString o)), (Str.ofString "host", .str (Str.ofString "localhost:8000"))]
def noOrigin : Array (Key × Val) := #[(Str.ofString "host", .str (Str.ofString "localhost:8000"))]

-- Theorem 2 (--cors https://a.example refuses every other origin) and 3 (no Origin is accepted).
#eval [("https://b.example", hdr "https://b.example"), ("null", hdr "null"), ("http://localhost:3000", hdr "http://localhost:3000")].map fun (o, h) =>
  (o, show' (runWith E2 {} (runWith' M_websocketOrigin.init M_websocketOrigin.dispatch 0 listed2 h)),
      show' (runWith E2 {} (runWith' M_wsHead.init M_wsHead.dispatch 3 listed2 h)))
#eval [("undefined", (pure .undef : JS Val)), ("true", pure (.bool true)), ("list", listed2)].map fun (n, c) =>
  (n, show' (runWith E2 {} (runWith' M_websocketOrigin.init M_websocketOrigin.dispatch 0 c noOrigin)),
      show' (runWith E2 {} (runWith' M_wsHead.init M_wsHead.dispatch 3 c noOrigin)))
