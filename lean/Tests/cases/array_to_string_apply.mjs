// An array read as a string (a repeated CLI flag in an error message), and
// `Array.prototype.push.apply(target, items)`.
export function main(log) {
  const pid = [12, 'x', null, undefined, true, 1.5]
  log.push(String(pid), `received: ${[3, 4]}`, String([]))
  const target = [1]
  Array.prototype.push.apply(target, [2, 3])
  Array.prototype.push.apply(target, undefined)
  log.push(target)
  try { Array.prototype.push.apply(target, 5) } catch (e) { log.push(e instanceof TypeError) }
}
