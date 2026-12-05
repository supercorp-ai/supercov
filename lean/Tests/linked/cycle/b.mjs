import { isOdd } from './a.mjs'
export const order = ['b evaluated (a not yet)']
export const b = typeof isOdd
export function isEven(n) { return n === 0 ? true : isOdd(n - 1) }
