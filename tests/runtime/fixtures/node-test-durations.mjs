// A node:test file under Supercov's adapter: one quick test, one that takes
// 300 ms, its last part in a t.after callback (node-test-durations.test.mjs).
import { test } from "../../../runtime/javascript/nodeTest.mjs";

test("quick", () => { });
test("slow", async (t) => {
    await new Promise((done) => setTimeout(done, 200));
    t.after(() => new Promise((done) => setTimeout(done, 100)));
});
