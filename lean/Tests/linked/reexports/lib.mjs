export let count = 0
export function bump() { count = count + 1 }
export default function shout(s) { return s.toUpperCase() + '!' }
export class Counter {
  constructor(n) { this.n = n }
  next() { bump(); return this.n + count }
}
