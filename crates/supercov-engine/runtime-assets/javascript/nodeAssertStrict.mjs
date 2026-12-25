// `node:assert/strict` for an ES module: the adapter `require` gives is nodeAssertStrict.cjs.
const own = process[Symbol.for(`supercov ${new URL("./", import.meta.url).href}`)];
const adapter = own?.part("./nodeAssertStrict.cjs") ?? process.getBuiltinModule("node:module").createRequire(import.meta.url)("./nodeAssertStrict.cjs");
export default adapter;
export const { Assert, AssertionError, CallTracker, deepEqual, deepStrictEqual, doesNotMatch,
    doesNotReject, doesNotThrow, equal, fail, ifError, match, notDeepEqual, notDeepStrictEqual,
    notEqual, notStrictEqual, ok, partialDeepStrictEqual, rejects, strict, strictEqual, throws } = adapter;
