// The zod model against zod 4: parse results and issue messages for the constructs the MCP SDK
// builds. Run it from a project that has zod installed (TestRuns/run.sh <project> <this file>).
import { test } from 'node:test'
import assert from 'node:assert/strict'
import * as z from 'zod/v4'

const Request = z.object({
  jsonrpc: z.literal('2.0'),
  id: z.union([z.string(), z.number().int()]),
  method: z.string(),
  params: z.looseObject({ _meta: z.record(z.string(), z.unknown()).optional() }).optional(),
})

test('objects strip unknown keys and keep optional absences', () => {
  const r = Request.safeParse({ jsonrpc: '2.0', id: 1, method: 'ping', extra: true })
  assert.equal(r.success, true)
  assert.deepEqual(r.data, { jsonrpc: '2.0', id: 1, method: 'ping' })
})

test('loose objects pass unknown keys through', () => {
  const r = Request.parse({ jsonrpc: '2.0', id: 'a', method: 'm', params: { x: 1, _meta: { k: 2 } } })
  assert.deepEqual(r.params, { x: 1, _meta: { k: 2 } })
})

test('issues name the path and the expected type', () => {
  const r = Request.safeParse({ jsonrpc: '1.0', id: 1.5, method: 3 })
  assert.equal(r.success, false)
  assert.deepEqual(
    r.error.issues.map((i) => [i.code, i.path.join('.'), i.message]),
    [
      ['invalid_value', 'jsonrpc', 'Invalid input: expected "2.0"'],
      ['invalid_union', 'id', 'Invalid input'],
      ['invalid_type', 'method', 'Invalid input: expected string, received number'],
    ],
  )
})

test('defaults, extend and preprocess', () => {
  const Base = z.object({ name: z.string(), tags: z.array(z.string()).default([]) })
  const More = Base.extend({ size: z.preprocess((v) => (v === null ? undefined : v), z.number().optional()) })
  assert.deepEqual(More.parse({ name: 'a', size: null }), { name: 'a', tags: [], size: undefined })
  assert.deepEqual(Object.keys(More.shape), ['name', 'tags', 'size'])
})

test('enums, refine and discriminated unions', () => {
  const Level = z.enum(['debug', 'info'])
  assert.equal(Level.safeParse('warn').error.issues[0].message, 'Invalid option: expected one of "debug"|"info"')
  const Even = z.number().refine((n) => n % 2 === 0, { message: 'odd' })
  assert.equal(Even.safeParse(3).error.issues[0].message, 'odd')
  const Content = z.discriminatedUnion('type', [
    z.object({ type: z.literal('text'), text: z.string() }),
    z.object({ type: z.literal('image'), data: z.string() }),
  ])
  assert.deepEqual(Content.parse({ type: 'image', data: 'x', more: 1 }), { type: 'image', data: 'x' })
  assert.equal(Content.safeParse({ type: 'audio' }).success, false)
})

test('a thrown parse error is a ZodError with the issues as its message', () => {
  try {
    z.string().parse(1)
    assert.fail('parsed')
  } catch (e) {
    assert.equal(e.name, 'ZodError')
    assert.equal(e.issues.length, 1)
    assert.equal(JSON.parse(e.message)[0].message, 'Invalid input: expected string, received number')
  }
})
