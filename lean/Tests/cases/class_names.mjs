// A class constructor's own `name`: a declaration's, a named expression's, the binding's for an
// anonymous one (NamedEvaluation), else ""; non-enumerable, and replaced by a static `name`.
class Foo {}
class Sub extends Foo {}
const Bar = class {}
const Named = class Inner {}
const o = { K: class {} }
class WithStatic { static name() { return 'static' } }
export function main(log) {
  log.push([Foo.name, Sub.name, Bar.name, Named.name, o.K.name, (class {}).name])
  log.push([new Sub().constructor.name, Object.keys(Foo), typeof WithStatic.name])
  let later
  later = class {}
  log.push(later.name)
}
