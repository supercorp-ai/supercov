import { early } from './b.mjs'
let seen
try { seen = typeof early } catch (e) { seen = 'dead zone: ' + (e instanceof ReferenceError) }
export const late = seen
