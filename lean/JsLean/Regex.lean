import JsLean.Builtins
/-!
# Regular expressions (ECMAScript, non-unicode and `u` mode)

Contract used by the translator and `JsLean.Methods`; the engine fills these in.
Anything not modelled is `unsup`, never a guess.
-/
namespace JsLean

/-- A regex literal `/source/flags` or `new RegExp(source, flags)`. -/
def regexNew (source flags : String) : JS Val :=
  return .ref (← alloc { kind := .regex source flags, props := #[(Str.ofString "lastIndex", .num 0)] })

/-- A method of a regex object: `test`, `exec`, and the `source`/`flags`/`global` getters. -/
def regexMethod (_d : Dispatch) (_a : Ref) (_o : Obj) (m : String) (_args : Array Val) : JS Val :=
  unsup s!"RegExp.prototype.{m}"

/-- A string method whose first argument is a regex: `replace`, `replaceAll`, `split`, `match`,
`matchAll`, `search`. `re` is the regex object's address. -/
def strRegexMethod (_d : Dispatch) (_s : Str) (m : String) (_re : Ref) (_args : Array Val) : JS Val :=
  unsup s!"String.prototype.{m} with a regex"

end JsLean
