/-- Run every recorded call into a changed module through both translations. -/
def main (args : List String) : IO UInt32 := do
  let againstRecording := !args.contains "--inputs-only"
  let mut counts : Std.HashMap String Nat := {}
  let mut shown : Std.HashMap String Nat := {}
  let mut calls : Nat := 0
  for line in ← IO.FS.lines (args.headD "/dev/stdin") do
    let .ok j := Json.parse line | continue
    let file := (j.getObjValAs? String "file").toOption.getD ""
    let some (b?, h?) := table.lookup file | continue
    -- Without a callable export the record can't be replayed alone (yet): count it apart.
    if (j.getObjValAs? String "export").toOption.isNone then
      counts := counts.insert "uncallable" (counts.getD "uncallable" 0 + 1)
      continue
    calls := calls + 1
    let fnName := (j.getObjValAs? String "fn").toOption.getD "?"
    let (verdict, detail) := match b?, h? with
      | some b, some h => checkRecord b h j againstRecording
      | none, _ => ("model", Json.str "base not translatable")
      | _, none => ("outside", Json.str "module removed or not translatable")
    counts := counts.insert verdict (counts.getD verdict 0 + 1)
    let key := s!"{verdict}:{file}:{fnName}"
    if verdict != "same" && shown.getD key 0 < 3 then
      shown := shown.insert key (shown.getD key 0 + 1)
      IO.println (Json.mkObj [("file", .str file), ("fn", .str fnName), ("test", (j.getObjVal? "test").toOption.getD .null), ("detail", detail)]).compress
  IO.println s!"recorded calls into changed modules: {calls}; {counts.toList}"
  IO.println (Json.mkObj [("summary", Json.mkObj ([("calls", Json.num (JsonNumber.fromNat calls))] ++
    counts.toList.map fun (k, n) => (k, Json.num (JsonNumber.fromNat n))))]).compress
  return 0
