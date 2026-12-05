// Translated code reaching the platform models: calls, `new`, methods, properties, numbers.
import { createHash } from 'node:crypto'
import { isIP } from 'node:net'
export function main(log) {
  const u = new URL('https://user@example.com:8080/a/b?x=1&y=2#frag')
  log.push([u.host, u.pathname, u.searchParams.get('y'), typeof u, String(u.port)])
  log.push([isIP('::1'), isIP('1.2.3.4'), isIP('nope')])
  log.push(createHash('sha256').update('abc').digest('hex').slice(0, 16))
  log.push([JSON.parse('{"a":[1,2.5]}').a, encodeURIComponent('a b&c'), parseInt('ff', 16)])
  log.push([(255).toString(16), (0.1 + 0.2).toString(), `${1 / 3}`, String(1e21), 2.5 + ''])
  const buf = Buffer.from('hi')
  log.push([buf.toString('hex'), buf.length])
}
