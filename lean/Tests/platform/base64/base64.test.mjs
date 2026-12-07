import { test } from 'node:test'
import assert from 'node:assert/strict'

test('btoa encodes byte strings with padding', () => {
  assert.deepEqual(
    ['', 'f', 'fo', 'foo', 'foob', 'fooba', 'foobar', '\u0000ÿ\u0080', String.fromCharCode(...Array.from({ length: 256 }, (_, i) => i))].map((s) => btoa(s)),
    ['', 'Zg==', 'Zm8=', 'Zm9v', 'Zm9vYg==', 'Zm9vYmE=', 'Zm9vYmFy', 'AP+A', Buffer.from(Array.from({ length: 256 }, (_, i) => i)).toString('base64')],
  )
  assert.equal(btoa(123), 'MTIz')
})

test('atob decodes, padded or not, around ASCII whitespace', () => {
  assert.deepEqual(['', 'Zg==', 'Zg', 'Zm8=', 'Zm9v', ' Zm9v\nYmFy ', 'AP+A'].map((s) => atob(s)), ['', 'f', 'f', 'fo', 'foo', 'foobar', '\u0000ÿ\u0080'])
  assert.equal(atob(btoa('round trip')), 'round trip')
  // the MCP SDK's utf8ToBase64 shape
  const utf8 = (s) => btoa(String.fromCodePoint(...new TextEncoder().encode(s)))
  assert.equal(utf8('héllo 😀'), Buffer.from('héllo 😀').toString('base64'))
})
