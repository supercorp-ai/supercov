// `node:test` for an ES module: the adapter `require` gives is nodeTest.cjs.
const own = process[Symbol.for(`supercov ${new URL("./", import.meta.url).href}`)];
const adapter = own?.part("./nodeTest.cjs") ?? process.getBuiltinModule("node:module").createRequire(import.meta.url)("./nodeTest.cjs");
export default adapter;
export const { after, afterEach, assert, before, beforeEach, describe, expectFailure,
    getTestContext, it, mock, only, run, skip, snapshot, suite, test, todo } = adapter;
