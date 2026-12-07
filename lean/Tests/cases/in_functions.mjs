// `k in f` for functions and classes: own name and length, Function.prototype's methods, a
// class's prototype and static members, properties assigned to a function.
export function main(log) {
  const handler = async () => 1
  function named(a, b) { return a + b }
  named.extra = 2
  class C {
    static helper() {}
  }
  log.push(['createTask' in handler, 'name' in handler, 'length' in named, 'call' in named])
  log.push(['extra' in named, 'missing' in named, 'prototype' in C, 'helper' in C, 'other' in C])
}
