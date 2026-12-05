- A `require` under Supercov resolves the way it does without it. While a
  module resolve hook is registered, Node resolves each `require` by way of
  URLs, the parent's path and the result converted there and back, and
  Supercov's hook passes every `require` on as it came. The hook is now off
  while a `require` resolves and back before any module code runs, so an
  `import` still finds it: files the copy lacks are noted as before, by
  `require` and by `import`. The answers are the same.
