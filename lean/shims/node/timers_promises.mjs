// node:timers/promises for programs run in Lean.
import { setTimeout as primSetTimeout, setImmediate as primSetImmediate, clearTimeout as primClearTimeout } from 'lean:prim'

export function setTimeout(ms, value, options) {
  return new Promise((resolve, reject) => {
    const signal = options === undefined ? undefined : options.signal
    if (signal !== undefined && signal.aborted) {
      reject(signal.reason)
      return
    }
    const timer = primSetTimeout(() => resolve(value), ms)
    if (options !== undefined && options.ref === false) timer.unref()
    if (signal !== undefined) {
      signal.addEventListener('abort', () => {
        primClearTimeout(timer)
        reject(signal.reason)
      })
    }
  })
}

export function setImmediate(value) {
  return new Promise((resolve) => primSetImmediate(() => resolve(value)))
}

export const scheduler = {
  wait: (ms) => setTimeout(ms),
  yield: () => setImmediate(),
}
