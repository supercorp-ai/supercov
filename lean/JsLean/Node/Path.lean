import JsLean.Node.Url
/-!
# `node:path` (POSIX)

Ported line for line from Node 24's `lib/path.js` (`posix`), on UTF-16 code units. `resolve` needs
`process.cwd()` when no argument is absolute; that is an effect, so `resolveAbs` returns `none` for it
and the caller leaves the call to the recording.
-/
namespace JsLean.Node

def slashU : UInt16 := 47
def dotU : UInt16 := 46

/-- Last index of `c` in `s`, or none. -/
def lastIdx (s : Str) (c : UInt16) : Option Nat := Id.run do
  let mut i := s.size
  for _ in [0:s.size] do
    i := i - 1
    if s[i]! == c then return some i
  return none

/-- `normalizeString(path, allowAboveRoot, '/', isPosixPathSeparator)`. -/
def normalizeString (path : Str) (allowAboveRoot : Bool) : Str := Id.run do
  let mut res : Str := #[]
  let mut lastSegmentLength : Nat := 0
  let mut lastSlash : Int := -1
  let mut dots : Int := 0
  let mut code : UInt16 := 0
  for i in [0:path.size + 1] do
    if i < path.size then code := path[i]!
    else if code == slashU then break
    else code := slashU
    if code == slashU then
      if lastSlash == (i : Int) - 1 || dots == 1 then
        pure ()
      else if dots == 2 then
        if res.size < 2 || lastSegmentLength != 2 || res[res.size - 1]! != dotU || res[res.size - 2]! != dotU then
          if res.size > 2 then
            let lastSlashIndex : Int := (res.size : Int) - lastSegmentLength - 1
            if lastSlashIndex == -1 then
              res := #[]
              lastSegmentLength := 0
            else
              res := res.extract 0 lastSlashIndex.toNat
              lastSegmentLength := match lastIdx res slashU with
                | some j => res.size - 1 - j
                | none => res.size
            lastSlash := i
            dots := 0
            continue
          else if res.size != 0 then
            res := #[]
            lastSegmentLength := 0
            lastSlash := i
            dots := 0
            continue
        if allowAboveRoot then
          res := if res.size > 0 then res ++ #[slashU, dotU, dotU] else #[dotU, dotU]
          lastSegmentLength := 2
      else
        let seg := path.extract (lastSlash + 1).toNat i
        res := if res.size > 0 then (res.push slashU) ++ seg else seg
        lastSegmentLength := i - (lastSlash + 1).toNat
      lastSlash := i
      dots := 0
    else if code == dotU && dots != -1 then
      dots := dots + 1
    else
      dots := -1
  return res

def isAbsPath (p : Str) : Bool := p.size > 0 && p[0]! == slashU

def pathNormalize (path : Str) : Str :=
  if path.isEmpty then #[dotU] else
  let isAbs := path[0]! == slashU
  let trailing := path[path.size - 1]! == slashU
  let p := normalizeString path !isAbs
  if p.isEmpty then
    if isAbs then #[slashU] else if trailing then #[dotU, slashU] else #[dotU]
  else
    let p := if trailing then p.push slashU else p
    if isAbs then #[slashU] ++ p else p

/-- `path.join` of strings (validated by the caller). -/
def pathJoin (parts : Array Str) : Str :=
  let ps := parts.filter (!·.isEmpty)
  if ps.isEmpty then #[dotU]
  else pathNormalize (ps.foldl (fun acc p => if acc.isEmpty then p else (acc.push slashU) ++ p) #[])

/-- `path.resolve` when some argument is absolute; `none` when it would read `process.cwd()`.
Arguments are already validated as strings. -/
def resolveAbs (args : Array Str) : Option Str := Id.run do
  if args.isEmpty || (args.size == 1 && (args[0]!.isEmpty || args[0]! == #[dotU])) then return none
  let mut resolved : Str := #[]
  let mut isAbs := false
  let mut i := args.size
  for _ in [0:args.size] do
    if isAbs then break
    i := i - 1
    let p := args[i]!
    if p.isEmpty then continue
    resolved := (p.push slashU) ++ resolved
    isAbs := p[0]! == slashU
  if !isAbs then return none
  return some (#[slashU] ++ normalizeString resolved false)

def pathRelative (from_ to_ : Str) : Option Str := do
  if from_ == to_ then return #[]
  let from_ ← resolveAbs #[from_]
  let to_ ← resolveAbs #[to_]
  if from_ == to_ then return #[]
  let fromStart := 1
  let fromEnd := from_.size
  let fromLen := fromEnd - fromStart
  let toStart := 1
  let toLen := to_.size - toStart
  let length := min fromLen toLen
  let mut lastCommonSep : Int := -1
  let mut i := 0
  for _ in [0:length] do
    let fc := from_[fromStart + i]!
    if fc != to_[toStart + i]! then break
    else if fc == slashU then lastCommonSep := i
    i := i + 1
  if i == length then
    if toLen > length then
      if to_[toStart + i]! == slashU then return to_.extract (toStart + i + 1) to_.size
      if i == 0 then return to_.extract (toStart + i) to_.size
    else if fromLen > length then
      if from_[fromStart + i]! == slashU then lastCommonSep := i
      else if i == 0 then lastCommonSep := 0
  let mut out : Str := #[]
  let mut j := (fromStart + lastCommonSep + 1).toNat
  for _ in [0:fromEnd + 2] do
    if j > fromEnd then break
    if j == fromEnd || from_[j]! == slashU then
      out := out ++ (if out.isEmpty then #[dotU, dotU] else #[slashU, dotU, dotU])
    j := j + 1
  return out ++ to_.extract (toStart + lastCommonSep).toNat to_.size

def pathDirname (path : Str) : Str := Id.run do
  if path.isEmpty then return #[dotU]
  let hasRoot := path[0]! == slashU
  let mut end_ : Int := -1
  let mut matchedSlash := true
  let mut i := path.size
  for _ in [0:path.size] do
    i := i - 1
    if i < 1 then break
    if path[i]! == slashU then
      if !matchedSlash then
        end_ := i
        break
    else matchedSlash := false
  if end_ == -1 then return if hasRoot then #[slashU] else #[dotU]
  if hasRoot && end_ == 1 then return #[slashU, slashU]
  return path.extract 0 end_.toNat

def pathBasename (path : Str) (suffix : Option Str) : Str := Id.run do
  let mut start := 0
  let mut end_ : Int := -1
  let mut matchedSlash := true
  if let some suf := suffix then
    if suf.size > 0 && suf.size ≤ path.size then
      if suf == path then return #[]
      let mut extIdx : Int := suf.size - 1
      let mut firstNonSlashEnd : Int := -1
      let mut i := path.size
      for _ in [0:path.size] do
        i := i - 1
        let code := path[i]!
        if code == slashU then
          if !matchedSlash then
            start := i + 1
            break
        else
          if firstNonSlashEnd == -1 then
            matchedSlash := false
            firstNonSlashEnd := i + 1
          if extIdx ≥ 0 then
            if code == suf[extIdx.toNat]! then
              extIdx := extIdx - 1
              if extIdx == -1 then end_ := i
            else
              extIdx := -1
              end_ := firstNonSlashEnd
      if (start : Int) == end_ then end_ := firstNonSlashEnd
      else if end_ == -1 then end_ := path.size
      return path.extract start end_.toNat
  let mut i := path.size
  for _ in [0:path.size] do
    i := i - 1
    if path[i]! == slashU then
      if !matchedSlash then
        start := i + 1
        break
    else if end_ == -1 then
      matchedSlash := false
      end_ := i + 1
  if end_ == -1 then return #[]
  return path.extract start end_.toNat

/-- The scan shared by `extname` and `parse`: from the end down to `stop`, returns
(startDot, startPart, end, preDotState). -/
def extScan (path : Str) (stop : Nat) : Int × Nat × Int × Int := Id.run do
  let mut startDot : Int := -1
  let mut startPart := 0
  let mut end_ : Int := -1
  let mut matchedSlash := true
  let mut preDotState : Int := 0
  let mut i := path.size
  for _ in [0:path.size] do
    if i ≤ stop then break
    i := i - 1
    let c := path[i]!
    if c == slashU then
      if !matchedSlash then
        startPart := i + 1
        break
      continue
    if end_ == -1 then
      matchedSlash := false
      end_ := i + 1
    if c == dotU then
      if startDot == -1 then startDot := i
      else if preDotState != 1 then preDotState := 1
    else if startDot != -1 then
      preDotState := -1
  return (startDot, startPart, end_, preDotState)

def pathExtname (path : Str) : Str :=
  let (startDot, startPart, end_, pre) := extScan path 0
  if startDot == -1 || end_ == -1 || pre == 0 || (pre == 1 && startDot == end_ - 1 && startDot == (startPart : Int) + 1) then #[]
  else path.extract startDot.toNat end_.toNat

/-- `path.parse`: root, dir, base, ext, name. -/
def pathParse (path : Str) : Str × Str × Str × Str × Str := Id.run do
  if path.isEmpty then return (#[], #[], #[], #[], #[])
  let isAbs := path[0]! == slashU
  let root : Str := if isAbs then #[slashU] else #[]
  let (startDot, startPart, end_, pre) := extScan path (if isAbs then 1 else 0)
  let mut base : Str := #[]
  let mut ext : Str := #[]
  let mut name : Str := #[]
  if end_ != -1 then
    let start := if startPart == 0 && isAbs then 1 else startPart
    if startDot == -1 || pre == 0 || (pre == 1 && startDot == end_ - 1 && startDot == (startPart : Int) + 1) then
      base := path.extract start end_.toNat
      name := base
    else
      name := path.extract start startDot.toNat
      base := path.extract start end_.toNat
      ext := path.extract startDot.toNat end_.toNat
  let dir : Str := if startPart > 0 then path.extract 0 (startPart - 1) else if isAbs then #[slashU] else #[]
  return (root, dir, base, ext, name)

/-- `path.format` from its string fields (an absent or empty field is `#[]`). -/
def pathFormat (dir root base name ext : Str) : Str :=
  let dir := if dir.isEmpty then root else dir
  let base := if !base.isEmpty then base else
    name ++ (if ext.isEmpty then #[] else (if ext[0]! == dotU then #[] else #[dotU]) ++ ext)
  if dir.isEmpty then base
  else if dir == root then dir ++ base else (dir.push slashU) ++ base

end JsLean.Node
