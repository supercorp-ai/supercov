// content-type for programs run in Lean.
import { parseContentType, formatContentType } from './express.mjs'

export const parse = parseContentType
export const format = formatContentType
export default { parse, format }
