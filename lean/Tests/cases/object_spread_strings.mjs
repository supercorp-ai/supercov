// Object spread of a string copies its characters under their indices; '' and falsy guards
// (`...(cond && { k })`) spread nothing.
export function main(log) {
  const flag = ''
  log.push({ ...'hi', a: 1, ...(flag && { b: 2 }), ...null, ...undefined })
  log.push(Object.keys({ ...'abc' }))
}
