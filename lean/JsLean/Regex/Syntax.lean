/-!
# Regular expression patterns: syntax tree and parser

ECMAScript 2025 pattern grammar (22.2.1) with the web-compatibility grammar of Annex B.1.2 when
neither `u` nor `v` is set. The parser works on characters: code points in `u` mode, code units
otherwise. Early errors are `PErr.syntax` (a `SyntaxError` in JavaScript); syntax this library does
not model (`\p{…}`, non-ASCII group names) is `PErr.unsup`.
-/
namespace JsLean.Regex

/-- `\d`, `\w`, `\s` (the negated forms carry a flag). -/
inductive CEsc where
  | digit | word | space
  deriving Inhabited, Repr, BEq, DecidableEq

/-- One member of a character class: a range of characters, or a class escape. -/
inductive CItem where
  | range (lo hi : Nat)
  | esc (e : CEsc) (neg : Bool)
  deriving Inhabited, Repr, BEq

inductive Node where
  | empty
  /-- One character (code unit, or code point in `u` mode). -/
  | char (c : Nat)
  | dot
  | cls (items : Array CItem) (neg : Bool)
  | seq (a b : Node)
  | alt (a b : Node)
  /-- A capturing group, numbered from 1. -/
  | group (idx : Nat) (n : Node)
  /-- A backreference: by number, or by name (every group of that name). -/
  | backref (idxs : List Nat)
  | bol
  | eol
  | wordB (neg : Bool)
  | look (behind neg : Bool) (n : Node)
  /-- A quantifier; `parenIndex` groups precede it and `parenCount` are inside it. -/
  | rep (min : Nat) (max : Option Nat) (greedy : Bool) (parenIndex parenCount : Nat) (n : Node)
  /-- A modifiers group `(?ims-ims:…)`: `some b` sets the flag for the inside. -/
  | mods (i m s : Option Bool) (n : Node)
  deriving Inhabited, Repr

inductive PErr where
  | syntax (msg : String)
  | unsup (msg : String)
  deriving Inhabited, Repr

/-- A parsed pattern. -/
structure Pattern where
  node : Node
  /-- Number of capturing groups. -/
  ncaps : Nat
  /-- Group names by group number (`none` for unnamed groups); index 0 is the whole match. -/
  names : Array (Option String)
  /-- Whether a modifiers group sets or clears `i`. -/
  iMods : Bool := false
  deriving Inhabited, Repr

def Node.hasIMod : Node → Bool
  | .seq a b | .alt a b => a.hasIMod || b.hasIMod
  | .group _ n | .look _ _ n | .rep _ _ _ _ _ n => n.hasIMod
  | .mods i _ _ n => i.isSome || n.hasIMod
  | _ => false

structure PCfg where
  src : Array Nat
  u : Bool
  /-- The `[+NamedCaptureGroups]` grammar parameter. -/
  named : Bool
  ncaps : Nat
  /-- Group names from the prescan, in group order. -/
  preNames : Array (Nat × String)

structure PSt where
  pos : Nat := 0
  groups : Nat := 0
  /-- Named groups so far: number, name, and the alternatives they sit in. -/
  named : Array (Nat × String × List (Nat × Nat)) := #[]
  altPath : List (Nat × Nat) := []
  disj : Nat := 0
  /-- Capturing groups being parsed (enclosing the cursor). -/
  open_ : List Nat := []

abbrev PM := ReaderT PCfg (StateT PSt (Except PErr))

def isDigit (c : Nat) : Bool := 48 ≤ c && c ≤ 57
def isHex (c : Nat) : Bool := isDigit c || (65 ≤ c && c ≤ 70) || (97 ≤ c && c ≤ 102)
def hexVal (c : Nat) : Nat := if isDigit c then c - 48 else if c ≥ 97 then c - 87 else c - 55
def isAsciiLetter (c : Nat) : Bool := (65 ≤ c && c ≤ 90) || (97 ≤ c && c ≤ 122)
def isSyntaxChar (c : Nat) : Bool :=
  [94, 36, 92, 46, 42, 43, 63, 40, 41, 91, 93, 123, 125, 124].contains c

namespace P

def err {α} (msg : String) : PM α := throw (.syntax msg)
/-- Past the parser's fuel: unreachable, since every level of nesting consumes a character. -/
def tooDeep {α} : PM α := throw (.unsup "a pattern nested deeper than the parser's fuel")
def peekAt (k : Nat) : PM (Option Nat) := do return (← read).src[(← get).pos + k]?
def peek : PM (Option Nat) := peekAt 0
def adv (k : Nat := 1) : PM Unit := modify fun s => { s with pos := s.pos + k }
def atEnd : PM Bool := do return (← get).pos ≥ (← read).src.size
def eat (c : Nat) : PM Bool := do
  if (← peek) == some c then adv; return true else return false

/-- Decimal digits at the cursor, if any. -/
def digits : PM (Option Nat) := do
  let mut v : Option Nat := none
  for _ in [0:(← read).src.size + 1] do
    match ← peek with
    | some c => if isDigit c then v := some ((v.getD 0) * 10 + (c - 48)); adv else break
    | none => break
  return v

/-- `{n}`, `{n,}`, `{n,m}` at the cursor (which is at `{`); restores the cursor when absent. -/
def bracedQuantifier : PM (Option (Nat × Option Nat)) := do
  let start := (← get).pos
  adv
  match ← digits with
  | none => modify (fun s => { s with pos := start }); return none
  | some n =>
    if ← eat 125 then return some (n, some n)
    if ← eat 44 then
      if ← eat 125 then return some (n, none)
      match ← digits with
      | some m => if ← eat 125 then return some (n, some m)
      | none => pure ()
    modify (fun s => { s with pos := start }); return none

/-- Hex digits: exactly `k` of them, or none consumed. -/
def hexN (k : Nat) : PM (Option Nat) := do
  let src := (← read).src
  let p := (← get).pos
  if p + k > src.size then return none
  let mut v := 0
  for i in [0:k] do
    let c := src[p + i]!
    if !isHex c then return none
    v := v * 16 + hexVal c
  adv k
  return some v

/-- After `\u`: `RegExpUnicodeEscapeSequence`. `none` (nothing consumed) when absent. -/
def unicodeEscape : PM (Option Nat) := do
  let cfg ← read
  if cfg.u then
    if (← peek) == some 123 then
      let start := (← get).pos
      adv
      let mut v := 0
      let mut n := 0
      for _ in [0:(← read).src.size + 1] do
        match ← peek with
        | some c => if isHex c then v := v * 16 + hexVal c; n := n + 1; adv; if v > 0x10FFFF then err "Invalid Unicode escape" else continue else break
        | none => break
      if n == 0 || !(← eat 125) then modify (fun s => { s with pos := start }); return none
      return some v
    match ← hexN 4 with
    | none => return none
    | some lead =>
      if 0xD800 ≤ lead && lead < 0xDC00 then
        let save := (← get).pos
        if (← peek) == some 92 && (← peekAt 1) == some 117 then
          adv 2
          match ← hexN 4 with
          | some tr => if 0xDC00 ≤ tr && tr < 0xE000 then return some (0x10000 + (lead - 0xD800) * 1024 + (tr - 0xDC00))
          | none => pure ()
          modify (fun s => { s with pos := save })
      return some lead
  else hexN 4

/-- Legacy octal escape, cursor at its first digit (0–7). -/
def legacyOctal : PM Nat := do
  let some d0 := ← peek | err "octal"
  adv
  let d0 := d0 - 48
  let isOct := fun (c : Option Nat) => match c with | some c => 48 ≤ c && c ≤ 55 | none => false
  if !isOct (← peek) then return d0
  let d1 := (← peek).get! - 48
  adv
  if d0 ≤ 3 && isOct (← peek) then
    let d2 := (← peek).get! - 48
    adv
    return d0 * 64 + d1 * 8 + d2
  return d0 * 8 + d1

/-- `CharacterEscape` after the backslash (not `c`, `k`, digits 1–9, or class escapes, which callers
handle). `inClass` allows `\-` in `u` mode. -/
def charEscape (inClass : Bool) : PM Nat := do
  let cfg ← read
  let some c := ← peek | err "\\ at end of pattern"
  match c with
  | 102 => adv; return 0x0C
  | 110 => adv; return 0x0A
  | 114 => adv; return 0x0D
  | 116 => adv; return 0x09
  | 118 => adv; return 0x0B
  | 48 =>
    let next ← peekAt 1
    let nextDigit := match next with | some d => isDigit d | none => false
    if cfg.u then
      if nextDigit then err "Invalid decimal escape" else adv; return 0
    else
      legacyOctal
  | 120 =>
    adv
    match ← hexN 2 with
    | some v => return v
    | none => if cfg.u then err "Invalid escape" else return 120
  | 117 =>
    adv
    match ← unicodeEscape with
    | some v => return v
    | none => if cfg.u then err "Invalid Unicode escape" else return 117
  | _ =>
    if cfg.u then
      if isSyntaxChar c || c == 47 || (inClass && c == 45) then adv; return c
      else err "Invalid escape"
    else
      if 49 ≤ c && c ≤ 55 then legacyOctal
      else if c == 107 && cfg.named then err "Invalid escape"
      else adv; return c

/-- `GroupName` after `<`, through `>`. -/
def groupName : PM String := do
  let some c := ← peek | err "Invalid capture group name"
  if c == 92 || c ≥ 128 then throw (.unsup "a group name with escapes or non-ASCII characters")
  if !(isAsciiLetter c || c == 36 || c == 95) then err "Invalid capture group name"
  let mut s := ""
  for _ in [0:(← read).src.size + 1] do
    match ← peek with
    | some c =>
      if isAsciiLetter c || isDigit c || c == 36 || c == 95 then s := s.push (Char.ofNat c); adv
      else if c == 62 then adv; return s
      else if c == 92 || c ≥ 128 then throw (.unsup "a group name with escapes or non-ASCII characters")
      else err "Invalid capture group name"
    | none => err "Invalid capture group name"
  return s

inductive CAtom where
  | ch (c : Nat)
  | esc (e : CEsc) (neg : Bool)

def classEscOf (c : Nat) : Option (CEsc × Bool) :=
  match c with
  | 100 => some (.digit, false) | 68 => some (.digit, true)
  | 119 => some (.word, false) | 87 => some (.word, true)
  | 115 => some (.space, false) | 83 => some (.space, true)
  | _ => none

def classAtom : PM CAtom := do
  let cfg ← read
  let some c := ← peek | err "Unterminated character class"
  if c != 92 then adv; return .ch c
  adv
  let some e := ← peek | err "\\ at end of pattern"
  if let some (k, n) := classEscOf e then adv; return .esc k n
  match e with
  | 98 => adv; return .ch 8
  | 45 => if cfg.u then adv; return .ch 45 else adv; return .ch 45
  | 99 =>
    match ← peekAt 1 with
    | some l =>
      if isAsciiLetter l || (!cfg.u && (isDigit l || l == 95)) then adv 2; return .ch (l % 32)
      else if cfg.u then err "Invalid class escape" else return .ch 92
    | none => if cfg.u then err "Invalid class escape" else return .ch 92
  | 112 | 80 => if cfg.u then throw (.unsup "Unicode property escapes") else adv; return .ch e
  | _ =>
    if 49 ≤ e && e ≤ 57 then
      if cfg.u then err "Invalid class escape"
      else if e ≥ 56 then adv; return .ch e
      else return .ch (← legacyOctal)
    if cfg.u && e == 66 then err "Invalid class escape"
    return .ch (← charEscape true)

def classBody : PM Node := do
  let cfg ← read
  let neg ← eat 94
  let mut items : Array CItem := #[]
  for _ in [0:(← read).src.size + 1] do
    if ← atEnd then err "Unterminated character class"
    if ← eat 93 then break
    let a ← classAtom
    if (← peek) == some 45 && (← peekAt 1) != some 93 && (← peekAt 1).isSome then
      adv
      let b ← classAtom
      match a, b with
      | .ch x, .ch y =>
        if x > y then err "Range out of order in character class"
        items := items.push (.range x y)
      | _, _ =>
        if cfg.u then err "Invalid character class"
        let toItem := fun (t : CAtom) => match t with | .ch x => CItem.range x x | .esc k n => .esc k n
        items := items.push (toItem a) |>.push (.range 45 45) |>.push (toItem b)
    else
      items := items.push (match a with | .ch x => .range x x | .esc k n => .esc k n)
  return .cls items neg

/-- Whether two groups with these alternative paths might both participate in a match. -/
def mightBoth (p q : List (Nat × Nat)) : Bool :=
  !(p.any fun (d, i) => q.any fun (d', j) => d == d' && i != j)

/-- Right-nested sequence and alternation. -/
def seqOf : List Node → Node
  | [] => .empty
  | [n] => n
  | n :: ns => .seq n (seqOf ns)

def altOf : List Node → Node
  | [] => .empty
  | [n] => n
  | n :: ns => .alt n (altOf ns)

def modFlag (c : Nat) : Option Nat := if c == 105 || c == 109 || c == 115 then some c else none

/-- A quantifier after a quantifiable term, if present. -/
def quantifier (atom : Node) (parenIndex parenCount : Nat) : PM Node := do
  let q : Option (Nat × Option Nat) ← match ← peek with
    | some 42 => adv; pure (some (0, none))
    | some 43 => adv; pure (some (1, none))
    | some 63 => adv; pure (some (0, some 1))
    | some 123 =>
      match ← bracedQuantifier with
      | some (n, m) =>
        if let some m := m then if n > m then err "numbers out of order in {} quantifier"
        pure (some (n, m))
      | none => if (← read).u then err "Incomplete quantifier" else pure none
    | _ => pure none
  match q with
  | none => return atom
  | some (n, m) =>
    let lazy ← eat 63
    return .rep n m (!lazy) parenIndex parenCount atom

/-- A term that may not be quantified: fail on a following quantifier. -/
def noQuantifier (n : Node) : PM Node := do
  match ← peek with
  | some 42 | some 43 | some 63 => err "Nothing to repeat"
  | some 123 =>
    if (← read).u then err "Nothing to repeat"
    match ← bracedQuantifier with
    | some _ => err "Nothing to repeat"
    | none => return n
  | _ => return n

/-- A backreference. One inside the group it refers to is always undefined, so it matches empty;
V8 compiles it as nothing at all (which matters for its `u`-mode surrogate-pair check). -/
def backref (idxs : List Nat) : PM Node := do
  let open_ := (← get).open_
  let inside := idxs.filter open_.contains
  if inside.isEmpty then return .backref idxs
  if inside.length == idxs.length then return .empty
  throw (.unsup "a named backreference inside one of several groups of that name")

mutual

def disjunction : Nat → PM Node
  | 0 => tooDeep
  | fuel + 1 => do
    let d := (← get).disj
    modify fun s => { s with disj := s.disj + 1, altPath := (d, 0) :: s.altPath }
    let mut alts := #[← alternative fuel]
    let mut k := 0
    for _ in [0:(← read).src.size + 1] do
      if (← peek) != some 124 then break
      adv
      k := k + 1
      modify fun s => { s with altPath := (d, k) :: s.altPath.tail }
      alts := alts.push (← alternative fuel)
    modify fun s => { s with altPath := s.altPath.tail }
    return altOf alts.toList

def alternative : Nat → PM Node
  | 0 => tooDeep
  | fuel + 1 => do
    let mut terms : Array Node := #[]
    for _ in [0:(← read).src.size + 1] do
      match ← peek with
      | none => break
      | some 124 => break
      | some 41 => break
      | some _ => terms := terms.push (← term fuel)
    return seqOf terms.toList

def groupRest : Nat → Nat → PM Node
  | 0 => fun _ => tooDeep
  | fuel + 1 => fun start => do
    let n ← disjunction fuel
    if !(← eat 41) then
      modify fun s => { s with pos := start }
      err "Unterminated group"
    return n

def openGroup : Nat → Nat → Nat → PM Node
  | 0 => fun _ _ => tooDeep
  | fuel + 1 => fun idx start => do
    modify fun s => { s with open_ := idx :: s.open_ }
    let n ← groupRest fuel start
    modify fun s => { s with open_ := s.open_.tail }
    return n

def term : Nat → PM Node
  | 0 => tooDeep
  | fuel + 1 => do
    let cfg ← read
    let some c := ← peek | err "unexpected end"
    let before := (← get).groups
    match c with
    | 94 => adv; noQuantifier .bol
    | 36 => adv; noQuantifier .eol
    | 92 =>
      match ← peekAt 1 with
      | some 98 => adv 2; noQuantifier (.wordB false)
      | some 66 => adv 2; noQuantifier (.wordB true)
      | _ => let a ← atom fuel; quantifier a before ((← get).groups - before)
    | 40 =>
      if (← peekAt 1) == some 63 then
        match ← peekAt 2 with
        | some 61 | some 33 =>
          let neg := (← peekAt 2) == some 33
          let start := (← get).pos
          adv 3
          let n ← groupRest fuel start
          let a := Node.look false neg n
          if cfg.u then noQuantifier a else quantifier a before ((← get).groups - before)
        | some 60 =>
          match ← peekAt 3 with
          | some 61 | some 33 =>
            let neg := (← peekAt 3) == some 33
            let start := (← get).pos
            adv 4
            let n ← groupRest fuel start
            noQuantifier (.look true neg n)
          | _ => let a ← atom fuel; quantifier a before ((← get).groups - before)
        | _ => let a ← atom fuel; quantifier a before ((← get).groups - before)
      else let a ← atom fuel; quantifier a before ((← get).groups - before)
    | _ => let a ← atom fuel; quantifier a before ((← get).groups - before)

def atom : Nat → PM Node
  | 0 => tooDeep
  | fuel + 1 => do
    let cfg ← read
    let some c := ← peek | err "unexpected end"
    match c with
    | 46 => adv; return .dot
    | 42 | 43 | 63 => err "Nothing to repeat"
    | 123 =>
      if cfg.u then err "Lone quantifier brackets"
      match ← bracedQuantifier with
      | some _ => err "Nothing to repeat"
      | none => adv; return .char 123
    | 125 | 93 => if cfg.u then err "Lone quantifier brackets" else adv; return .char c
    | 91 => adv; classBody
    | 40 =>
      let start := (← get).pos
      adv
      if !(← eat 63) then
        let idx := (← get).groups + 1
        modify fun s => { s with groups := idx }
        return .group idx (← openGroup fuel idx start)
      match ← peek with
      | some 58 => adv; groupRest fuel start
      | some 60 =>
        adv
        let name ← groupName
        let idx := (← get).groups + 1
        let path := (← get).altPath
        for (_, nm, p) in (← get).named do
          if nm == name && mightBoth p path then err "Duplicate capture group name"
        modify fun s => { s with groups := idx, named := s.named.push (idx, name, path) }
        return .group idx (← openGroup fuel idx start)
      | _ =>
        -- modifiers `(?ims-ims:`
        let mut add : List Nat := []
        let mut rem : List Nat := []
        for _ in [0:(← read).src.size + 1] do
          match ← peek with
          | some f => match modFlag f with
            | some f => if add.contains f then err "Repeated flag in flag group" else add := f :: add; adv
            | none => break
          | none => break
        let dash ← eat 45
        if dash then
          for _ in [0:(← read).src.size + 1] do
            match ← peek with
            | some f => match modFlag f with
              | some f => if add.contains f || rem.contains f then err "Repeated flag in flag group" else rem := f :: rem; adv
              | none => break
            | none => break
        if !(← eat 58) then err "Invalid group"
        if dash && add.isEmpty && rem.isEmpty then err "Invalid flag group"
        if !dash && add.isEmpty then err "Invalid group"
        let flag := fun (f : Nat) => if add.contains f then some true else if rem.contains f then some false else none
        return .mods (flag 105) (flag 109) (flag 115) (← groupRest fuel start)
    | 92 => adv; atomEscape fuel
    | _ => adv; return .char c

def atomEscape : Nat → PM Node
  | 0 => tooDeep
  | _ + 1 => do
    let cfg ← read
    let some e := ← peek | err "\\ at end of pattern"
    if let some (k, n) := classEscOf e then adv; return .cls #[.esc k n] false
    if 49 ≤ e && e ≤ 57 then
      let start := (← get).pos
      let some n := ← digits | err "decimal escape"
      if n ≤ cfg.ncaps then return ← backref [n]
      if cfg.u then err "Invalid escape"
      modify fun s => { s with pos := start }
      if e ≥ 56 then adv; return .char e
      return .char (← legacyOctal)
    match e with
    | 107 =>
      if cfg.named then
        adv
        if !(← eat 60) then err "Invalid named reference"
        let name ← groupName
        let idxs := cfg.preNames.toList.filterMap fun (i, nm) => if nm == name then some i else none
        if idxs.isEmpty then err "Invalid named capture referenced"
        backref idxs
      else adv; return .char 107
    | 99 =>
      match ← peekAt 1 with
      | some l =>
        if isAsciiLetter l then adv 2; return .char (l % 32)
        else if cfg.u then err "Invalid unicode escape" else return .char 92
      | none => if cfg.u then err "Invalid unicode escape" else return .char 92
    | 112 | 80 => if cfg.u then throw (.unsup "Unicode property escapes") else adv; return .char e
    | _ => return .char (← charEscape false)

end

end P

/-- Count capturing groups and collect group names, skipping escapes and classes. -/
def prescan (src : Array Nat) : Nat × Array (Nat × String) := Id.run do
  let mut i := 0
  let mut n := 0
  let mut names : Array (Nat × String) := #[]
  let mut inClass := false
  for _ in [0:src.size + 1] do
    if !(i < src.size) then break
    let c := src[i]!
    if c == 92 then i := i + 2; continue
    if inClass then
      if c == 93 then inClass := false
      i := i + 1; continue
    if c == 91 then inClass := true; i := i + 1; continue
    if c == 40 then
      if src[i+1]? == some 63 then
        if src[i+2]? == some 60 && src[i+3]? != some 61 && src[i+3]? != some 33 then
          n := n + 1
          let mut j := i + 3
          let mut nm := ""
          for _ in [0:src.size] do
            if !(j < src.size && src[j]! != 62) then break
            nm := nm.push (Char.ofNat src[j]!); j := j + 1
          names := names.push (n, nm)
      else n := n + 1
    i := i + 1
  return (n, names)

/-- Pattern characters: code points in `u` mode, code units otherwise. -/
def patternChars (source : String) (u : Bool) : Array Nat :=
  if u then source.toList.toArray.map (·.toNat)
  else source.toList.foldl (fun acc c =>
    let n := c.toNat
    if n < 0x10000 then acc.push n
    else let m := n - 0x10000; (acc.push (0xD800 + m / 1024)).push (0xDC00 + m % 1024)) #[]

def parse (source : String) (u : Bool) : Except PErr Pattern := do
  let src := patternChars source u
  let (ncaps, preNames) := prescan src
  let cfg : PCfg := { src, u, named := u || !preNames.isEmpty, ncaps, preNames }
  let (node, st) ← (do
      let n ← P.disjunction (8 * src.size + 16)
      if !(← P.atEnd) then
        if (← P.peek) == some 41 then P.err "Unmatched ')'" else P.err "Unexpected character"
      return n : PM Node).run cfg |>.run {}
  let mut names : Array (Option String) := Array.replicate (st.groups + 1) none
  for (i, nm, _) in st.named do names := names.set! i (some nm)
  return { node, ncaps := st.groups, names, iMods := node.hasIMod }

end JsLean.Regex
