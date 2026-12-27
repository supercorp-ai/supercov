"use strict";
// When a test of Vitest's starts and ends, and when its file has ended, told
// to Supercov's setup files (vitest.mjs, vitestStrong.mjs).
//
// A test starts before any of its hooks runs or any of its fixtures is set up,
// and ends after all of them. So the suite is given what tells of it as it is:
// what Vitest's own `beforeEach` is given runs once the test's automatic
// fixtures are there, and may have no parameter but a list of the fixtures it
// uses.

const { then } = Promise.prototype;

/**
 * `starts` is given a test and its context, before each attempt, and `ends` the
 * test, what `starts` gave back and the attempt's state. `over` is given the
 * file once nothing of it runs any more, and `settles`, where given, is waited
 * for before that, when its `afterAll` hooks have run.
 */
function follow(vitest, suite, { starts, ends, settles, over }) {
    // The runner says how long a file took once its hooks, in whichever order
    // they run, and its own fixtures are done, and any of their errors is noted.
    const whenOver = (file) => Object.defineProperty(file.result, "duration", {
        configurable: true,
        set(value) {
            Object.defineProperty(file.result, "duration", { configurable: true, enumerable: true, value, writable: true });
            over(file);
        },
    });
    // Vitest 4.1 and later. An `async` function that waits for a test has a
    // line of its own in the stacks of some of the test's errors.
    if (vitest.aroundEach) {
        suite.on("aroundEach", (run, context) => {
            const started = starts(context.task, context);
            return Reflect.apply(then, run(), [() => ends(context.task, started, context.task.result?.state)]);
        });
        suite.on("aroundAll", (run, file) => {
            whenOver(file);
            return Reflect.apply(then, run(), [settles]);
        });
        return;
    }
    let attempt;
    function attemptEnds(ended, state = ended?.task.result?.state) {
        if (!ended || ended !== attempt)
            return;
        attempt = undefined;
        ends(ended.task, ended.started, state);
    }
    suite.on("beforeEach", (context) => {
        // `meta` before 0.30.
        const task = context.task ?? context.meta;
        // Before 2.1 what is to run after a test runs after its last attempt
        // alone. This one says that the one before it has ended, and one that
        // runs again for having failed has the state of a new one.
        if (attempt?.task === task)
            attemptEnds(attempt, task.result.state === "run" ? "fail" : undefined);
        attempt = undefined;
        const current = { task, started: starts(task, context) };
        attempt = current;
        // As `onTestFinished` does, which takes a stack for each. Of the
        // functions given to it the first is called last.
        (task.onFinished ??= []).push(() => attemptEnds(current));
    });
    // Before 1.3 nothing calls those, and a hook after a test may be given no
    // context of it.
    if (!vitest.onTestFinished)
        suite.on("afterEach", () => attemptEnds(attempt));
    suite.on("beforeAll", (file) => {
        whenOver(file);
        // Called, and waited for, after the `afterAll` hooks.
        return settles;
    });
}

module.exports = { follow };
