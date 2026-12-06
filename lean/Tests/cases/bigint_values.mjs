// Bigints are held, compared and typed; arithmetic on them is outside the model, so a branch
// that would do it must not run.
const EPOCH_TICKS = 621355968000000000n
export function main(log) {
  const ticks = (windows) => (windows ? EPOCH_TICKS * 10n : 'skipped')
  log.push([typeof EPOCH_TICKS, EPOCH_TICKS === 621355968000000000n, 1n === 2n, [5n].includes(5n), ticks(false)])
  const m = new Map([[1, 7n]])
  log.push([m.get(1) === 7n, typeof m.get(1)])
}
