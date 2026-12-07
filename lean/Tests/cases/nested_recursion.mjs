// A nested function declaration that calls itself, also called by a sibling declared before it
// (an argument parser's alias table).
export function main(log) {
  const aliases = {}
  function setArg(key) { addAlias(key, key.toUpperCase()) }
  function addAlias(key, alias) {
    if (!aliases[key]) aliases[key] = [alias]
    if (!aliases[alias]) addAlias(alias, key)
  }
  setArg('k')
  log.push(JSON.stringify(aliases))
  function fact(n) { return n <= 1 ? 1 : n * fact(n - 1) }
  log.push(fact(5))
}
