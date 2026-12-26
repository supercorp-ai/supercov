// Tests in which code of one context runs in the middle of a call of another's,
// in each way Node has for that. Every probe says whose it was by the store
// that Node itself keeps, for the evidence to be held against.
import { EventEmitter, EventEmitterAsyncResource } from "node:events";
import { writeFileSync } from "node:fs";
import { finished, PassThrough } from "node:stream";
import { afterEach, before, beforeEach, describe, test } from "../../../runtime/javascript/nodeTest.mjs";
import * as runtime from "../../../runtime/javascript/runtime.mjs";

const [, , scenario, toldTo] = process.argv;
// Node's own, which asks for nothing in this program's name.
const node = process[Symbol.for("supercov.builtin")];
const hooks = node("node:async_hooks");
const { createHook } = hooks;
let made = 0;
hooks.createHook = (functions) => {
  made += 1;
  return createHook(functions);
};

const told = [];
const file = runtime.registerProbeV2({ key: "contexts", points: 2, decisionWidths: [] });
function reach(name) {
  const { scope, phaseId } = runtime.coverageCarrier();
  told.push([name, scope ? scope.attemptId : null, phaseId ?? null]);
  runtime.coverageHit(name);
}
process.on("exit", () => writeFileSync(toldTo, JSON.stringify({ made, told })));

const pause = (milliseconds) => new Promise((done) => setTimeout(done, milliseconds));
const wrapped = (callback) => runtime.withNodeAssertionPhase("assert.ok", "contexts.mjs:1:1", callback);
function inPlace(callback) {
  const phase = runtime.openNodeAssertionPhase("assert.ok", "contexts.mjs:2:1");
  try {
    return phase.close(callback());
  } catch (error) {
    throw phase.fail(error);
  }
}

// What a context leaves waiting goes on in it, whatever has happened since.
async function wait(name, times) {
  for (let time = 0; time < times; time += 1) {
    await pause(1);
    reach(`${name}, waiting`);
    await null;
    reach("all who wait");
  }
}

// The first test leaves something behind, and the second sets it off in the
// middle of a call of its own, and of an assertion there.
function setOff(leave, start) {
  let left;
  wait("no test", 12);
  test("leaves it", async () => {
    wait("the first", 12);
    left = await leave();
    reach("left");
  });
  test("sets it off", async () => {
    reach("before");
    start(left);
    reach("after");
    wrapped(() => {
      reach("in an assertion");
      start(left);
      reach("in the assertion, after");
    });
    inPlace(() => {
      reach("in place");
      start(left);
      reach("in place, after");
    });
    reach("after the assertions");
    await null;
    reach("later");
    wrapped(() => wait("an assertion", 4));
  });
  test("comes next", () => reach("next"));
  test("waits for all", () => wait("the last", 20));
}
const parserOf = ({ HTTPParser }) => [() => {
  const parser = new HTTPParser();
  parser.initialize(HTTPParser.REQUEST, {});
  parser[HTTPParser.kOnHeadersComplete] = () => { reach("parsed"); };
  return parser;
}, (parser) => parser.execute(Buffer.from("GET / HTTP/1.1\r\n\r\n"))];
const streamOf = ({ JSStream }) => [() => {
  const stream = new JSStream();
  stream.onread = () => reach("read");
  return stream;
}, (stream) => stream.readBuffer(Buffer.from("read"))];
const emitter = () => {
  const made = new EventEmitterAsyncResource({ name: "contexts" });
  made.on("set off", () => reach("listened"));
  return made;
};
const script = ({ createContext, runInContext }) => [() => {
  const context = createContext({ reach }, { microtaskMode: "afterEvaluate" });
  runInContext("gates = []; for (let i = 0; i < 3; i += 1) new Promise((go) => gates.push(go)).then(() => reach('went on ' + i))", context);
  return context;
}, (context) => runInContext("gates.shift()()", context)];

const scenarios = {
  // What a file of tests does without any of that.
  calls() {
    reach("outside");
    setTimeout(() => reach("outside, later"), 1);
    wait("outside", 8);
    before(() => reach("before all"));
    beforeEach(() => reach("before each"));
    afterEach(async () => { reach("after each"); await null; reach("after each, later"); });
    test("at once", () => {
      reach("one");
      wrapped(() => { reach("one, asserted"); inPlace(() => reach("one, in place")); reach("one, asserted again"); });
      reach("one");
      reach("one again");
    });
    test("later", async () => {
      reach("two");
      const work = (async () => { await pause(2); reach("two, beside"); })();
      await null;
      reach("two");
      reach("two, later");
      await wrapped(async () => { reach("two, asserted"); await pause(1); reach("two, asserted later"); });
      inPlace(() => reach("two, in place"));
      reach("two, after a timer");
      await work;
      setImmediate(() => reach("two, left running"));
    });
    test("calls back", (_, done) => { reach("three"); setImmediate(() => { reach("three, later"); done(); }); });
    describe("together", { concurrency: true }, () => {
      reach("in the suite");
      for (const name of ["left", "right"])
        test(name, async () => {
          for (let time = 0; time < 3; time += 1) {
            reach(name);
            reach("both");
            await pause(1);
            wrapped(() => reach("both, asserted"));
          }
        });
    });
    test("has subtests", async (t) => {
      t.beforeEach(() => reach("before a subtest"));
      reach("parent");
      const child = t.test("child", async (t) => {
        reach("child");
        const grandchild = t.test("grandchild", () => reach("grandchild"));
        reach("child, after the start");
        await grandchild;
        reach("child, later");
      });
      reach("parent, after the start");
      await child;
      reach("parent, later");
    });
    test("has a thenable", async () => {
      await { then(done) { reach("asked"); queueMicrotask(() => { reach("a microtask"); done(); }); } };
      process.nextTick(() => reach("a tick"));
      await pause(1);
      reach("told");
    });
    test("listens", () => {
      const emitter = new EventEmitter();
      emitter.on("told", () => reach("heard"));
      wrapped(() => emitter.emit("told"));
      emitter.emit("told");
    });
    test("throws", { todo: true }, () => {
      reach("thrower");
      wrapped(() => { reach("thrower, asserted"); throw new Error("no"); });
    });
    test("after one that threw", () => reach("last"));
  },
  // Node runs what is told of a stream's end in the context that asked.
  stream() {
    setOff(() => {
      const ends = [1, 2, 3].map((at) => {
        const stream = new PassThrough();
        finished(stream, () => reach(`ended ${at}`));
        return stream;
      });
      return ends;
    }, (streams) => streams.shift().emit("close"));
  },
  emitter: () => setOff(emitter, (left) => left.emit("set off")),
  // Bound to an object, the function that enters the scope is read once.
  kept: () => setOff(() => emitter().asyncResource.bind(() => reach("bound"), {}), (bound) => bound()),
  replaced() {
    setOff(() => {
      const left = emitter();
      const { asyncResource } = left;
      const { prototype } = Object.getPrototypeOf(asyncResource.constructor);
      const { runInAsyncScope } = prototype;
      prototype.runInAsyncScope = function (...args) {
        if (this === asyncResource)
          reach("in the program's own");
        return Reflect.apply(runInAsyncScope, this, args);
      };
      return left;
    }, (left) => left.emit("set off"));
  },
  overwritten() {
    setOff(() => {
      const left = emitter();
      left.asyncResource.runInAsyncScope = (callback, receiver, ...args) => Reflect.apply(callback, receiver, args);
      return left;
    }, (left) => left.emit("set off"));
  },
  ticks() {
    setOff(() => {
      const gates = [];
      for (const at of [1, 2, 3])
        (async () => { await new Promise((go) => gates.push(go)); reach(`waited ${at}`); })();
      return gates;
    }, (gates) => { gates.shift()(); process._tickCallback(); });
  },
  binding() { setOff(...streamOf(process.binding("js_stream"))); },
  "late binding"() {
    let start;
    setOff(() => {
      const [leave, use] = streamOf(process.binding("js_stream"));
      start = use;
      return leave();
    }, (left) => start(left));
  },
  addon() {
    test("loads one", () => {
      reach("before");
      try { process.dlopen({ exports: {} }, "none.node"); } catch { reach("caught"); }
    });
    test("comes next", () => reach("next"));
  },
  // A probe a test reaches again and again once it has waited.
  loop() {
    test("turns", async () => {
      await null;
      for (let time = 0; time < 100_000; time += 1)
        file.hit(0);
      reach("turned");
      await null;
      reach("later");
    });
    test("comes next", async () => {
      reach("next");
      file.hit(1);
      await pause(1);
      reach("next, later");
      wrapped(() => reach("next, asserted"));
    });
    setTimeout(() => reach("outside"), 1);
  },
};
// By a module the program asks for: before its first test, or only in one.
for (const [name, uses] of Object.entries({
  "node:_http_common": parserOf,
  "node:async_hooks": ({ AsyncResource }) => [() => new AsyncResource("contexts"), (left) => left.runInAsyncScope(() => reach("in its scope"))],
  "node:inspector": ({ Session }) => [() => {
    const session = new Session();
    session.connect();
    return session;
  }, (session) => session.post("Runtime.evaluate", { expression: "1" }, () => reach("answered"))],
  "node:vm": script,
})) {
  scenarios[name] = async () => setOff(...uses(await import(name)));
  scenarios[`late ${name}`] = () => {
    let start;
    setOff(async () => {
      const [leave, use] = uses(await import(name));
      start = use;
      return leave();
    }, (left) => start(left));
  };
}
await scenarios[scenario]();
