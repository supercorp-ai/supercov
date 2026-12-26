// Every way a test can end, each under a name of its own.
import { afterEach, describe, it, test } from "../../../runtime/javascript/nodeTest.mjs";

const wait = (milliseconds) => new Promise((done) => setTimeout(done, milliseconds));
const fail = () => { throw new Error("no"); };

test("passes", () => {});
test("fails", fail);
test("passes later", async () => { await wait(1); });
test("fails later", async () => { await wait(1); fail(); });
test("calls back", (_, done) => { setImmediate(done); });
test("calls back with an error", (_, done) => { setImmediate(done, new Error("no")); });
test("has no body");
test("is skipped", { skip: true }, fail);
test.skip("is skipped by name", fail);
test("skips itself", (t) => { t.skip(); });
test("skips itself and fails", (t) => { t.skip(); fail(); });
test("is to do", { todo: true }, fail);
test.todo("is to do by name", fail);
test.todo("is to do without a body");
test("says it is to do", (t) => { t.todo(); fail(); });
// Node 22 fails the first two and passes the third, as it does any other.
test("fails as expected", { expectFailure: true }, fail);
describe("a suite that is to fail", { expectFailure: true }, () => { it("fails as its suite expects", fail); });
test("passes unexpectedly", { expectFailure: true }, () => {});
test.expectFailure?.("fails as expected by name", fail);
test("meets its plan", (t) => { t.plan(1); t.assert.ok(true); });
test("does not meet its plan", (t) => { t.plan(1); });
test("has a subtest that fails", async (t) => { await t.test("is a subtest that fails", fail); });
test("has a subtest by this", async function () { await this.test("is a subtest of this", () => {}); });
test("has a hook that fails", (t) => { t.after(fail); });
describe("a suite with a hook that fails", () => {
  afterEach(fail);
  it("is failed by its suite's hook", () => {});
});
test("runs out of time before it ends", { timeout: 10 }, async () => { await wait(50); });
// Node's own timer for a test's time keeps no process alive.
test("runs out of time", { timeout: 10 }, () => new Promise(() => { setTimeout(() => {}, 50); }));
test("waits for those", async () => { await wait(100); });
