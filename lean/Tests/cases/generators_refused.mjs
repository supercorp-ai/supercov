// expect: OUTSIDE untranslated function
// A generator is refused on its own; the module and the class around it still translate.
export function main(log) {
  class Pool { *ids() { yield 1 } size() { return 0 } }
  log.push(['before'])
  for (const id of new Pool().ids()) log.push(id)
}
