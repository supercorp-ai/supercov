/-- Run every recorded call into an affected module through both revisions' programs. -/
def main (args : List String) : IO UInt32 := do
  let againstRecording := !args.contains "--inputs-only"
  let mut counts : Std.HashMap String Nat := {}
  let mut shown : Std.HashMap String Nat := {}
  let mut calls : Nat := 0
  let mut reasons : Std.HashMap String Nat := {}
  let mut envs : Std.HashMap Nat Json := {}
  let h ← IO.FS.Handle.mk (args.headD "/dev/stdin") .read
  repeat
    let line ← h.getLine
    if line.isEmpty then break
    let .ok j := Json.parse line | continue
    if (j.getObjValAs? String "kind").toOption == some "environment" then
      envs := envs.insert ((j.getObjValAs? Nat "env").toOption.getD 0) j
      continue
    let file := (j.getObjValAs? String "file").toOption.getD ""
    let some (b?, h?) := table.lookup file | continue
    let fnName := (j.getObjValAs? String "fn").toOption.getD "?"
    let fnLine := (j.getObjValAs? Nat "line").toOption.getD 0
    -- Inner closures and class-field arrows are not module-level entries: they run inside the
    -- calls that create them, so they are counted apart, not checked alone.
    if let some b := b? then
      if (pickFid b.functions fnName fnLine).isNone then
        counts := counts.insert "not callable alone" (counts.getD "not callable alone" 0 + 1)
        continue
    calls := calls + 1
    let (verdict, detail) := match b?, h? with
      | some b, some h => checkTargets b h j againstRecording (envs.getD ((j.getObjValAs? Nat "env").toOption.getD 0) .null)
      | none, _ => ("model", Json.str "module not in the base revision")
      | _, none => ("outside", Json.str "module removed or not translatable")
    counts := counts.insert verdict (counts.getD verdict 0 + 1)
    -- Why calls fall outside: the model's (or the recording's) missing piece, by message.
    if verdict == "model" || verdict == "outside" then
      let side := if verdict == "model" then "base" else "head"
      let why := match detail.getObjVal? side with
        | .ok o => (o.getObjValAs? String "outside").toOption.getD "(disagrees with the recording)"
        | _ => (detail.getStr?.toOption.getD "?")
      let why := (why.splitOn " near line").headD why
      reasons := reasons.insert why (reasons.getD why 0 + 1)
    let key := s!"{verdict}:{file}:{fnName}"
    if verdict != "same" && shown.getD key 0 < 2 then
      shown := shown.insert key (shown.getD key 0 + 1)
      IO.println (Json.mkObj [("file", .str file), ("fn", .str fnName), ("test", (j.getObjVal? "test").toOption.getD .null), ("detail", detail)]).compress
  IO.println s!"recorded calls into affected modules: {calls}; {counts.toList}"
  for (w, n) in (reasons.toList.toArray.qsort (fun a b => a.2 > b.2)).toList.take 15 do
    IO.println s!"  outside: {n} × {w}"
  IO.println (Json.mkObj [("summary", Json.mkObj ([("calls", Json.num (JsonNumber.fromNat calls))] ++
    counts.toList.map fun (k, n) => (k, Json.num (JsonNumber.fromNat n))))]).compress
  return 0
