// `node:assert` for an ES module: the adapter `require` gives is nodeAssert.cjs.
const own = process[Symbol.for(`supercov ${new URL("./", import.meta.url).href}`)];
const adapter = own?.part("./nodeAssert.cjs") ?? process.getBuiltinModule("node:module").createRequire(import.meta.url)("./nodeAssert.cjs");
export default adapter;
export const { Assert, AssertionError, CallTracker, deepEqual, deepStrictEqual, doesNotMatch,
    doesNotReject, doesNotThrow, equal, fail, ifError, match, notDeepEqual, notDeepStrictEqual,
    notEqual, notStrictEqual, ok, partialDeepStrictEqual, rejects, strict, strictEqual, throws } = adapter;
