import JsLean.Regex
/-! # Method calls: regex objects and regex arguments first, then the other built-ins -/
namespace JsLean

def regexArgMethods : List String := ["replace", "replaceAll", "split", "match", "matchAll", "search"]

def callMethod (d : Dispatch) (recv : Val) (m : String) (args : Array Val) : JS Val := do
  match recv with
  | .ref a =>
    let o ← load a
    if o.kind matches .regex .. then
      if (o.props.find? (·.1 == Str.ofString m)).isNone then return ← regexMethod d a o m args
    if m == "next" then
      if let some r ← iterNext a o then return r
  | .str s =>
    if regexArgMethods.contains m then
      if let some (Val.ref r) := args[0]? then
        if (← load r).kind matches .regex .. then return ← strRegexMethod d s m r args
  | _ => pure ()
  callMethodBase d recv m args

end JsLean
