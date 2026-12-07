import { test } from 'node:test'
import assert from 'node:assert/strict'

const count = (name) => process.getActiveResourcesInfo().filter((n) => n === name).length

test('referenced timers and immediates are listed while they hold the event loop', async () => {
  const timeouts = count('Timeout')
  const immediates = count('Immediate')
  const once = setTimeout(() => {}, 1000)
  const every = setInterval(() => {}, 1000)
  const soon = setImmediate(() => {})
  const listed = [count('Timeout') - timeouts, count('Immediate') - immediates]
  once.unref()
  const afterUnref = count('Timeout') - timeouts
  once.ref()
  const afterRef = count('Timeout') - timeouts
  clearInterval(every)
  clearImmediate(soon)
  clearTimeout(once)
  assert.deepEqual(
    [listed, afterUnref, afterRef, count('Timeout') - timeouts, count('Immediate') - immediates],
    [[2, 1], 1, 2, 0, 0],
  )
})

test('a timeout that fired is no longer listed', async () => {
  const timeouts = count('Timeout')
  await new Promise((resolve) => setTimeout(resolve, 5))
  assert.equal(count('Timeout') - timeouts, 0)
})
