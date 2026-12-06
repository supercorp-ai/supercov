// expect: FUEL
// A loop that never ends stops on the run's step budget (Heap.steps), long before loopBound
// would end it: nested loops of 1000 × 1000 × 1000 iterations.
export function main(log) {
  let n = 0
  for (let i = 0; i < 1000; i++) for (let j = 0; j < 1000; j++) for (let k = 0; k < 1000; k++) n++
  log.push(n)
}
