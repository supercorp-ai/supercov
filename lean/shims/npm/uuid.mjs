// uuid for programs run in Lean: version-4 UUIDs from the same counter as `crypto.randomUUID`,
// so a run is deterministic.
const PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i

export function v4() {
  return crypto.randomUUID()
}

export function validate(id) {
  return typeof id === 'string' && (PATTERN.test(id) || id === NIL)
}

export function version(id) {
  if (!validate(id)) throw new TypeError('Invalid UUID')
  return parseInt(id.slice(14, 15), 16)
}

export const NIL = '00000000-0000-0000-0000-000000000000'

export default { v4, validate, version, NIL }
