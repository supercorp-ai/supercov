// What every Node process of a measured command runs before its own code
// (`--import`): beforeProgram.cjs. An ES module is what Node waits for here.
const shared = Symbol.for(`supercov ${new URL("./", import.meta.url).href}`);
if (process[shared] === undefined) {
    // A process given this preload alone: a child, or a worker with flags of
    // its own. The other one loads what both share.
    const { createRequire } = process.getBuiltinModule?.("node:module") ?? await import("node:module");
    createRequire(import.meta.url)("./v8CoverageHook.cjs");
}
const { modules, part } = process[shared];
modules.import = (name) => import(name);
await part("./beforeProgram.cjs")();
