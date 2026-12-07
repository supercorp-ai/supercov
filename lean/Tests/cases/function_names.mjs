// A function's `name` where the source decides it: declarations, named expressions, the binding,
// key or default an anonymous one is defined at, call arguments, `export default`.
function declared() {}
const arrow = () => {}
let later
later = function () {}
const named = function inner() {}
const paren = (() => {})
export default function () {}

class C {
  method() {}
  get size() { return 0 }
  static helper() {}
  field = () => {}
  #secret = () => {}
  revealSecret() { return this.#secret.name }
}

export function main(log) {
  const o = { k: () => {}, 'quoted key': function () {}, m() {} }
  const { d = () => {} } = {}
  let e
  e ??= () => {}
  const seen = []
  ;[1].forEach(function (x) { seen.push(x) })
  const passed = ((f) => f.name)(() => {})
  const c = new C()
  const local = () => {}
  log.push([declared.name, arrow.name, later.name, named.name, paren.name, local.name])
  log.push([o.k.name, o['quoted key'].name, o.m.name, d.name, e.name, passed])
  log.push([c.method.name, C.helper.name, c.field.name, c.revealSecret()])
}
