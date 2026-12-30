import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import vm from "node:vm";
import test from "node:test";

process.env.SUPERCOV_RUN_ID = "function-text";
const runtimeUrl = pathToFileURL(resolve(import.meta.dirname, "../../runtime/javascript/runtime.mjs")).href;
const { registerProbeV2, strongSlot, withRequestPhase } = await import(runtimeUrl);

const native = Function.prototype.toString;
const definition = () => ({ key: "function-text", points: 8, decisionWidths: [1], defaultCount: 1 });
registerProbeV2(definition());

// The helpers of an instrumented file, whose names a function's text holds.
const HELPERS = ["__scF7", "__scC8", "__scS9", "__scH10", "__scE11", "__scCH3", "__scK6", "__scDS27", "__scDE28", "__scOS16", "__scRV24", "__scSE222",
  "__scOCE26", "__supercovSelectShortV217", "__supercovSelectRightV218", "__supercovSelectNextV223", "__supercovSelectNamedRightV219",
  "__supercovStrong", "__supercovCompareV229", "__supercovArithV230", "__supercovAssignV231", "__supercovMethodV232", "__supercovValueV233",
  "__supercovTrackV234", "__supercovResumeV235", "__supercovWithRequestPhase12", "__supercovParenthesizedAssignmentValue13", "_scF35", "_scCall1", "_scSw"];
const written = (text, names = HELPERS) => new Function(...names, `return ${text}`)();
const elsewhere = (text) => new Function(`return ${text}`)();

test("a probe that is a statement of its own leaves the author's text", () => {
  for (const [instrumented, author] of [
    ["function add(a, b) { __scH10(57);return a + b; }", "function add(a, b) { return a + b; }"],
    ["function add(a, b) {\n  __scH10(1);__scH10(2);const c = a;\n  1&&__scE11(2,4);return c + b;\n}", "function add(a, b) {\n  const c = a;\n  return c + b;\n}"],
    ["function twice(list) {\n  for (const one of list) {__scS9[5]===__scC8.e||__scH10(5);one(); }\n}", "function twice(list) {\n  for (const one of list) {one(); }\n}"],
    ["function none() {\n  // Nothing yet.\n  __scH10(4);}", "function none() {\n  // Nothing yet.\n}"],
    ["function none() {/* Nothing yet. */ __scH10(4);}", "function none() {/* Nothing yet. */}"],
    ["(a = __scDS27(__scF7,0,1), { b = __scDS27(__scF7,1,a.c) } = __scDS27(__scF7,2,{}), c = __scDS27(__scF7,3,'(')) => {__scDE28(__scF7,0,1,2);return a;}", "(a = 1, { b = a.c } = {}, c = '(') => {return a;}"],
    ["(a) => {return __supercovSelectShortV217(__scF7,1,a.b,0) || __supercovSelectRightV218(__scF7,1,2);}", "(a) => {return a.b || 2;}"],
    // As a printer spreads it over lines, and in a classic script.
    ["(a) => {\n  __scS9[5] === __scC8.e || __scH10(5);\n  return a;\n}", "(a) => {\n  return a;\n}"],
    ["(a) => {__scH10_0a1b2c3d(5);return a;}", "(a) => {return a;}"],
  ]) assert.equal(`${written(instrumented, [...HELPERS, "__scH10_0a1b2c3d"])}`, author);
  // What only looks like one of the names is the author's.
  const own = written("(__scHelper, _scSelect) => __scHelper(_scSelect)");
  assert.equal(`${own}`, "(__scHelper, _scSelect) => __scHelper(_scSelect)");
});

test("a helper around a value gives back the value where the text runs", async () => {
  const gives = async (instrumented, given, expected) => {
    const text = `${written(instrumented)}`;
    assert.doesNotMatch(text, /__s/);
    assert.deepEqual(await elsewhere(text)(...given), expected, text);
    return text;
  };
  await gives("(a) => __scRV24(__scF7,3,a)", [4], 4);
  await gives("(a) => ((_scCall1=0),__scOCE26(__scF7,1,a[(_scCall1=1,`f`)]?.(...(_scCall1=2,__scF7.none),5),_scCall1))", [{ f: (x) => x * 2 }], 10);
  await gives("(a) => { switch (a) { case 1: if(!_scSw)__scCH3(`0a:case:0`);_scSw=true;__scH10(4);return 'one'; } }", [1], "one");
  await gives("async (a) => {__supercovResumeV235(__scF7);return __supercovResumeV235(__scF7,await a);}", [Promise.resolve(6)], 6);
  await gives("(a) => __supercovTrackV234(__scF7,12,[`x`],a)", [{ x: 1 }], { x: 1 });
  await gives("(on) => on(__supercovWithRequestPhase12((request) => request.url,`get`))", [(handler) => handler({ url: "/" })], "/");
  await gives("(h) => { h = __supercovParenthesizedAssignmentValue13(function () {},`h`); return h.name; }", [], "");
  await gives("(h) => { (h ||= __supercovSelectNamedRightV219(__scF7,1,() => 1,`h`)); return h.name; }", [], "h");
  await gives("(s) => __supercovMethodV232(`a.js:1:1`,s,`trim`).trim()", [" x "], "x");
  await gives("(a) => __supercovValueV233(`a.js:1:1`,a)", [3], 3);
  await gives("(a) => { let t = 1; t += __supercovAssignV231(`a.js:1:1`,t,a,0); return t; }", [3], 4);
  await gives("(a) => __supercovStrong.a===3?(__supercovStrong.h(),-a):__supercovStrong.a===4?(__supercovStrong.h(),0):a", [3], 3);
  for (const [op, sign] of ["<", "<=", ">", ">="].entries()) for (const [a, b] of [[1, 2], [2, 2], [3, 2]])
    await gives(`(a, b) => __supercovCompareV229(\`a.js:1:1\`,a,b,${op})`, [a, b], elsewhere(`(a, b) => a ${sign} b`)(a, b));
  await gives("(a, b) => __supercovCompareV229(`a.js:1:1`,a,b,4)", [7, 0], 7);
  for (const [op, sign] of ["+", "-", "*", "/", "%", "<<", ">>", "&", "|"].entries())
    await gives(`(a, b) => __supercovArithV230(\`a.js:1:1\`,a,b,${op})`, [13, 3], elsewhere(`(a, b) => a ${sign} b`)(13, 3));
  // Where it is written does not show: two functions of one text tell the same.
  const [one, two] = [["1:1", 3, 1], ["9:9", 40, 2]].map(([at, point, call]) =>
    `${written(`(a) => __supercovCompareV229(\`a.js:${at}\`,((_scCall${call}=0),__scRV24(__scF7,${point},a.b)),1,0)`, [...HELPERS, "_scCall2"])}`);
  assert.equal(one, two);
});

test("request registration keeps arrays and options, and a handler shows its own source", () => {
  const handlers = [() => {}, () => {}];
  for (const value of [handlers, { fn: handlers[0] }, null, undefined])
    assert.equal(withRequestPhase(value), value);
  const handler = written("(request) => {__scH10(1);return request.url;}");
  const wrapped = withRequestPhase(handler);
  assert.notEqual(wrapped, handler);
  assert.equal(wrapped.toString(), "(request) => {return request.url;}");
  assert.equal(Function.prototype.toString.call(withRequestPhase(wrapped)), handler.toString());
  assert.equal(String(withRequestPhase(handlers[0])), String(handlers[0]));
  assert.equal(withRequestPhase(function (n) { return this.value + n; }).call({ value: 2 }, 3), 5);
});

test("only the text of a measured function changes", () => {
  const { toString } = Function.prototype;
  assert.notEqual(toString, native);
  assert.equal(`${toString}`, native.call(native));
  assert.deepEqual([toString.name, toString.length, "prototype" in toString], [native.name, native.length, false]);
  assert.deepEqual(Object.keys(Function.prototype), []);
  for (const f of [Object, Map.prototype.get, (a) => a, class { #a = 1; }, function* () {}, async () => {}, (() => {}).bind(1), new Proxy(() => {}, {})])
    assert.equal(`${f}`, native.call(f));
  assert.throws(() => toString.call({}), TypeError);
  // Asked again, a function tells the same.
  const measured = written("(a) => {__scH10(1);return a;}");
  assert.equal(`${measured}`, `${measured}`);
});

test("the functions of another realm do so once code of it has loaded", () => {
  const text = "String((a) => {__scH10(1);return a;})";
  for (const load of ["register({ key: 'other', points: 1, decisionWidths: [], defaultCount: 0 })", "slot('src/a.js', {})"]) {
    const realm = vm.createContext({ register: registerProbeV2, slot: strongSlot });
    assert.equal(vm.runInContext(text, realm), "(a) => {__scH10(1);return a;}");
    vm.runInContext(load, realm);
    assert.equal(vm.runInContext(text, realm), "(a) => {return a;}");
  }
  // Nothing of a realm that lets nothing change does.
  const frozen = vm.createContext({ register: registerProbeV2 });
  vm.runInContext("Object.freeze(Function.prototype); register({ key: 'frozen', points: 1, decisionWidths: [], defaultCount: 0 })", frozen);
  assert.equal(vm.runInContext(text, frozen), "(a) => {__scH10(1);return a;}");
});

test("a test's stand-ins change no text", () => {
  // The runtime of a process of its own, whose built-ins a test takes away.
  const result = spawnSync(process.execPath, ["--input-type=module", "-e", `
    const { registerProbeV2 } = await import(${JSON.stringify(runtimeUrl)});
    registerProbeV2({ key: "stand-ins", points: 1, decisionWidths: [], defaultCount: 0 });
    const measured = new Function("__scH10", "_scCall1", "return (a, b = ((_scCall1=0),a?.c)) => {__scH10(1);return b;}")();
    for (const [holder, names] of [[globalThis, ["RegExp", "Map", "Set", "Reflect", "Object"]], [String.prototype, ["replace", "match", "split", "includes"]],
      [Array.prototype, ["join", "includes"]], [Map.prototype, ["get", "set", "has"]], [Object, ["keys"]]])
      for (const name of names) holder[name] = () => { throw new Error(name); };
    process.stdout.write(Function.prototype.toString.call(measured));
  `], { encoding: "utf8", env: { ...process.env, SUPERCOV_RUN_ID: "stand-ins" } });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "(a, b = ((Reflect._sc0=0),a?.c)) => {return b;}");
});
