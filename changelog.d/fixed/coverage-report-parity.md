- Node's own coverage and c8 count the statements after a guard (`if (!x)
  return;`) as often as they ran, as without Supercov: they counted them as
  often as the function ran.
