// Date in UTC: time values, ISO strings, UTC fields; now from the clock.
import { test } from 'node:test'
import assert from 'node:assert'

test('time values and ISO strings', () => {
  const cases = [0, 1, -1, 86399999, 951782400000, 1709164800000, 253402300799999, -62198755200000, 8.64e15, -8.64e15, 1.5, -0.5]
  const out = cases.map((t) => { const d = new Date(t); return [d.getTime(), d.toISOString(), d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCDay(), d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds(), d.getUTCMilliseconds()] })
  assert.deepStrictEqual(out, [
    [0, '1970-01-01T00:00:00.000Z', 1970, 0, 1, 4, 0, 0, 0, 0],
    [1, '1970-01-01T00:00:00.001Z', 1970, 0, 1, 4, 0, 0, 0, 1],
    [-1, '1969-12-31T23:59:59.999Z', 1969, 11, 31, 3, 23, 59, 59, 999],
    [86399999, '1970-01-01T23:59:59.999Z', 1970, 0, 1, 4, 23, 59, 59, 999],
    [951782400000, '2000-02-29T00:00:00.000Z', 2000, 1, 29, 2, 0, 0, 0, 0],
    [1709164800000, '2024-02-29T00:00:00.000Z', 2024, 1, 29, 4, 0, 0, 0, 0],
    [253402300799999, '9999-12-31T23:59:59.999Z', 9999, 11, 31, 5, 23, 59, 59, 999],
    [-62198755200000, '-000001-01-01T00:00:00.000Z', -1, 0, 1, 5, 0, 0, 0, 0],
    [8.64e15, '+275760-09-13T00:00:00.000Z', 275760, 8, 13, 6, 0, 0, 0, 0],
    [-8.64e15, '-271821-04-20T00:00:00.000Z', -271821, 3, 20, 2, 0, 0, 0, 0],
    [1, '1970-01-01T00:00:00.001Z', 1970, 0, 1, 4, 0, 0, 0, 1],
    [0, '1970-01-01T00:00:00.000Z', 1970, 0, 1, 4, 0, 0, 0, 0],
  ])
})

test('parsing the date time string format', () => {
  const texts = ['2020-01-01', '2020-01', '2020', '2020-01-01T10:20:30Z', '2020-01-01T10:20:30.5Z', '2020-01-01T10:20:30.123456Z',
    '2020-01-01T10:20+02:00', '2020-06-15T23:59:59.999-05:30', '+002020-01-01', '-000001-01-01T00:00:00Z', '2020-01-01T24:00:00Z',
    '2020-02-30', '2021-02-29', '2020-13-01', '2020-01-01T25:00Z', 'nonsense', '', '-000000-01-01T00:00:00Z', '2020-01-01T10:20:30+24:00']
  assert.deepStrictEqual(texts.map((t) => Date.parse(t)), texts.map((t) => new Date(t).getTime()))
  assert.deepStrictEqual(texts.map((t) => Date.parse(t)), [1577836800000, 1577836800000, 1577836800000, 1577874030000, 1577874030500,
    1577874030123, 1577866800000, 1592285399999, 1577836800000, -62198755200000, 1577923200000, 1583020800000, 1614556800000, NaN, NaN, NaN, NaN, NaN, NaN])
})

test('Date.UTC, invalid dates, JSON and comparison', () => {
  assert.deepStrictEqual([Date.UTC(2020, 0, 1), Date.UTC(2020, 12, 1), Date.UTC(2020, -1, 31), Date.UTC(99, 0), Date.UTC(2020, 1, 30, 25, 61, 61, 1001), Date.UTC(NaN)],
    [1577836800000, 1609459200000, 1577750400000, 915148800000, 1583114522001, NaN])
  const bad = new Date(NaN)
  assert.strictEqual(Number.isNaN(bad.getTime()), true)
  assert.throws(() => bad.toISOString(), RangeError)
  assert.strictEqual(bad.toJSON(), null)
  assert.strictEqual(JSON.stringify({ at: new Date(0), bad }), '{"at":"1970-01-01T00:00:00.000Z","bad":null}')
  const a = new Date(5), b = new Date(a)
  assert.strictEqual(b.getTime(), 5)
  assert.strictEqual(b instanceof Date, true)
  assert.strictEqual(typeof b, 'object')
  assert.deepStrictEqual([new Date(3), new Date(1), new Date(2)].sort((x, y) => x.getTime() - y.getTime()).map((d) => d.valueOf()), [1, 2, 3])
  assert.strictEqual(new Date(10).valueOf() - new Date(4).getTime(), 6)
})

test('now', async () => {
  const before = Date.now()
  const d = new Date()
  assert.match(d.toISOString(), /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/)
  assert.ok(d.getTime() >= before && d.getTime() - before < 1000)
  await new Promise((r) => setTimeout(r, 20))
  assert.ok(new Date().getTime() - d.getTime() >= 19)
})
