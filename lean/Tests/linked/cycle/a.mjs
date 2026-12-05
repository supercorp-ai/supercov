import { b, isEven, order } from './b.mjs'
order.push('a evaluated')
export const a = 'a sees b=' + b
export const aLog = order
export function isOdd(n) { return n === 0 ? false : isEven(n - 1) }
export function callB(n) { return [isEven(n), isOdd(n)] }
