import JsLean.Regex
import JsLean.Node.Url
/-!
# `node:net`: `isIP`, `isIPv4`, `isIPv6`, and `BlockList` address matching

`isIP*` are Node's own regular expressions (`lib/internal/net.js`) run through `JsLean.Regex`.
Addresses for `BlockList` are parsed like libuv's `inet_pton` (a `%zone` suffix is dropped), and
rules match as Node's `SocketAddressBlockList` does, IPv4-mapped IPv6 addresses included.
-/
namespace JsLean.Node
open Regex

def v4Seg : String := "(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[0-9])"
def v4Str : String := s!"(?:{v4Seg}\\.)\{3}{v4Seg}"
def v6Seg : String := "(?:[0-9a-fA-F]{1,4})"
def ipv4Source : String := s!"^{v4Str}$"
def ipv6Source : String :=
  "^(?:" ++
  s!"(?:{v6Seg}:)\{7}(?:{v6Seg}|:)|" ++
  s!"(?:{v6Seg}:)\{6}(?:{v4Str}|:{v6Seg}|:)|" ++
  s!"(?:{v6Seg}:)\{5}(?::{v4Str}|(?::{v6Seg})\{1,2}|:)|" ++
  s!"(?:{v6Seg}:)\{4}(?:(?::{v6Seg})\{0,1}:{v4Str}|(?::{v6Seg})\{1,3}|:)|" ++
  s!"(?:{v6Seg}:)\{3}(?:(?::{v6Seg})\{0,2}:{v4Str}|(?::{v6Seg})\{1,4}|:)|" ++
  s!"(?:{v6Seg}:)\{2}(?:(?::{v6Seg})\{0,3}:{v4Str}|(?::{v6Seg})\{1,5}|:)|" ++
  s!"(?:{v6Seg}:)\{1}(?:(?::{v6Seg})\{0,4}:{v4Str}|(?::{v6Seg})\{1,6}|:)|" ++
  s!"(?::(?:(?::{v6Seg})\{0,5}:{v4Str}|(?::{v6Seg})\{1,7}|:))" ++
  ")(?:%[0-9a-zA-Z-.:]{1,})?$"

def regexTest (source : String) (s : Str) : JS Bool := do
  let (pat, fl) ← regexCompile source ""
  return (← JsLean.search (prepare pat fl s) 0 false).isSome

def isIPv4Str (s : Str) : JS Bool := regexTest ipv4Source s
def isIPv6Str (s : Str) : JS Bool := regexTest ipv6Source s

/-! ## inet_pton / inet_ntop -/

/-- libuv `inet_pton4`: four decimal octets, no leading zeros. -/
def pton4 (s : Array Nat) : Option (Array Nat) := Id.run do
  let parts := splitOn s 46
  if parts.size != 4 then return none
  let mut out : Array Nat := #[]
  for p in parts do
    if p.isEmpty || p.size > 3 || !p.all isDigitC then return none
    if p.size > 1 && p[0]! == 48 then return none
    let v := p.foldl (fun a d => a * 10 + (d - 48)) 0
    if v > 255 then return none
    out := out.push v
  return some out

/-- libuv `inet_pton6` (zone dropped): sixteen bytes. -/
def pton6 (s0 : Array Nat) : Option (Array Nat) := Id.run do
  let s := match s0.findIdx? (· == 37) with | some i => s0.extract 0 i | none => s0
  let mut tp : Array Nat := #[]
  let mut colonp : Option Nat := none
  let mut i := 0
  if s[0]? == some 58 then
    if s[1]? != some 58 then return none
    i := 1
  let mut curtok := i
  let mut sawXdigit := false
  let mut val := 0
  let mut nd := 0
  for _ in [0:s.size + 1] do
    if i ≥ s.size then break
    let ch := s[i]!
    i := i + 1
    if let some d := hexVal? ch then
      val := val * 16 + d
      nd := nd + 1
      if nd > 4 then return none
      sawXdigit := true
      continue
    if ch == 58 then
      curtok := i
      if !sawXdigit then
        if colonp.isSome then return none
        colonp := some tp.size
        continue
      else if i ≥ s.size then return none
      if tp.size + 2 > 16 then return none
      tp := tp.push (val / 256) |>.push (val % 256)
      sawXdigit := false; val := 0; nd := 0
      continue
    if ch == 46 && tp.size + 4 ≤ 16 then
      match pton4 (s.extract curtok s.size) with
      | some b => tp := tp ++ b; sawXdigit := false; break
      | none => return none
    return none
  if sawXdigit then
    if tp.size + 2 > 16 then return none
    tp := tp.push (val / 256) |>.push (val % 256)
  if let some cp := colonp then
    if tp.size == 16 then return none
    let n := tp.size - cp
    tp := tp.extract 0 cp ++ Array.replicate (16 - tp.size) 0 ++ tp.extract cp tp.size
    let _ := n
  if tp.size != 16 then return none
  return some tp

/-- BIND-style `inet_ntop6`, as libuv prints addresses (embedded IPv4 for mapped/compatible). -/
def ntop6 (b : Array Nat) : String := Id.run do
  let w : Array Nat := (List.range 8).toArray.map fun i => b[2*i]! * 256 + b[2*i+1]!
  let mut best : Option (Nat × Nat) := none
  let mut cur : Option (Nat × Nat) := none
  for i in [0:8] do
    if w[i]! == 0 then
      cur := match cur with | none => some (i, 1) | some (s, l) => some (s, l + 1)
    else
      if let some (s, l) := cur then
        if best.isNone || l > best.get!.2 then best := some (s, l)
      cur := none
  if let some (s, l) := cur then
    if best.isNone || l > best.get!.2 then best := some (s, l)
  if let some (_, l) := best then if l < 2 then best := none
  let mut out := ""
  let mut i := 0
  for _ in [0:9] do
    if i ≥ 8 then break
    if let some (s, l) := best then
      if i ≥ s && i < s + l then
        if i == s then out := out ++ ":"
        i := i + 1
        continue
    if i != 0 then out := out ++ ":"
    if i == 6 && best.map (·.1) == some 0 && (best.map (·.2) == some 6 || (best.map (·.2) == some 5 && w[5]! == 0xffff)) then
      out := out ++ s!"{b[12]!}.{b[13]!}.{b[14]!}.{b[15]!}"
      i := 8
      break
    out := out ++ hexLower w[i]!
    i := i + 1
  if let some (s, l) := best then if s + l == 8 then out := out ++ ":"
  return out

def ntop4 (b : Array Nat) : String := s!"{b[0]!}.{b[1]!}.{b[2]!}.{b[3]!}"

/-! ## Matching -/

/-- An address: family 4 or 6, and its bytes. -/
structure Addr where
  fam : Nat
  bytes : Array Nat
  deriving Inhabited, BEq

def Addr.str (a : Addr) : String := if a.fam == 4 then ntop4 a.bytes else ntop6 a.bytes

def isMapped (b : Array Nat) : Bool :=
  b.size == 16 && (b.extract 0 10).all (· == 0) && b[10]! == 255 && b[11]! == 255

def bytesCmp (a b : Array Nat) : Ordering := Id.run do
  for i in [0:min a.size b.size] do
    if a[i]! < b[i]! then return .lt
    if a[i]! > b[i]! then return .gt
  return .eq

/-- `SocketAddress::compare`: none when an IPv4 address meets an unmapped IPv6 one. -/
def addrCmp (x y : Addr) : Option Ordering :=
  if x.fam == y.fam then some (bytesCmp x.bytes y.bytes)
  else if x.fam == 4 then (if isMapped y.bytes then some (bytesCmp x.bytes (y.bytes.extract 12 16)) else none)
  else (if isMapped x.bytes then some (bytesCmp (x.bytes.extract 12 16) y.bytes) else none)

def prefixEq (a b : Array Nat) (bits : Nat) : Bool := Id.run do
  for i in [0:bits] do
    let x := a[i / 8]! / 2 ^ (7 - i % 8) % 2
    let y := b[i / 8]! / 2 ^ (7 - i % 8) % 2
    if x != y then return false
  return true

def inSubnet (x net : Addr) (prefix_ : Nat) : Bool :=
  if x.fam == net.fam then prefixEq x.bytes net.bytes prefix_
  else if x.fam == 4 then prefixEq (#[0,0,0,0,0,0,0,0,0,0,255,255] ++ x.bytes) net.bytes prefix_
  else isMapped x.bytes && prefixEq (x.bytes.extract 12 16) net.bytes prefix_

inductive Rule where
  | addr (a : Addr)
  | range (s e : Addr)
  | subnet (n : Addr) (p : Nat)
  deriving Inhabited

def Rule.check (r : Rule) (x : Addr) : Bool :=
  match r with
  | .addr a => addrCmp x a == some .eq
  | .range s e => (match addrCmp x s with | some .lt | none => false | _ => true) &&
                  (match addrCmp x e with | some .gt | none => false | _ => true)
  | .subnet n p => inSubnet x n p

def Rule.str (r : Rule) : String :=
  let fam := fun (a : Addr) => if a.fam == 4 then "IPv4" else "IPv6"
  match r with
  | .addr a => s!"Address: {fam a} {a.str}"
  | .range s e => s!"Range: {fam s} {s.str}-{e.str}"
  | .subnet n p => s!"Subnet: {fam n} {n.str}/{p}"

def parseAddr (s : Str) (fam : Nat) : Option Addr :=
  let cs := codePoints s
  if fam == 4 then (pton4 cs).map (⟨4, ·⟩) else (pton6 cs).map (⟨6, ·⟩)

/-- Rules as heap values (`Kind.native` data): kind tag, family, address bytes, end or prefix. -/
def Rule.toVals (r : Rule) : Array Val :=
  let b := fun (a : Addr) => Val.str (a.bytes.map (·.toUInt16))
  match r with
  | .addr a => #[.num 0, .num a.fam.toFloat, b a, .undef]
  | .range s e => #[.num 1, .num s.fam.toFloat, b s, b e]
  | .subnet n p => #[.num 2, .num n.fam.toFloat, b n, .num p.toFloat]

def rulesOfVals (d : Array Val) : Array Rule := Id.run do
  let mut out : Array Rule := #[]
  for k in [0:d.size / 4] do
    let fam := match d[4*k+1]! with | .num f => f.toUInt64.toNat | _ => 4
    let bytes := fun (v : Val) => match v with | .str s => s.map (·.toNat) | _ => #[]
    let a : Addr := ⟨fam, bytes d[4*k+2]!⟩
    match d[4*k]! with
    | .num 0 => out := out.push (.addr a)
    | .num 1 => out := out.push (.range a ⟨fam, bytes d[4*k+3]!⟩)
    | _ => out := out.push (.subnet a (match d[4*k+3]! with | .num f => f.toUInt64.toNat | _ => 0))
  return out

end JsLean.Node
