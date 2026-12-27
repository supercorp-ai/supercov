import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';

const { follow } = createRequire(import.meta.url)(
  '../../runtime/javascript/vitestHooks.cjs',
);

/**
 * One file of two tests, the second tried again, gone through as the runner of
 * a Vitest of `version` does: what `follow` told, among what the project ran.
 */
async function told(version) {
  const log = [];
  const hooks = {
    aroundAll: [],
    aroundEach: [],
    beforeAll: [],
    beforeEach: [],
    afterEach: [],
    afterAll: [],
  };
  const suite = { on: (name, hook) => hooks[name].push(hook) };
  follow(
    {
      ...(version >= 4.1 ? { aroundEach() {} } : {}),
      ...(version >= 1.3 ? { onTestFinished() {} } : {}),
    },
    suite,
    {
      starts(task) {
        log.push(`${task.name} starts`);
        return `${task.name}'s start`;
      },
      ends(task, started, state) {
        assert.equal(started, `${task.name}'s start`);
        log.push(`${task.name} ends: ${state}`);
      },
      async settles() {
        await null;
        log.push('file settles');
      },
      over(file) {
        log.push(`file over: ${file.result.state}`);
        assert.equal(typeof file.result.duration, 'number');
      },
    },
  );
  // The project's own come after a setup file's.
  suite.on('beforeEach', () => void log.push('before'));
  suite.on('afterEach', () => void log.push('after'));
  suite.on('afterAll', () => void log.push('after all'));

  const file = { result: { state: 'run' } };
  const around = async (name, ran, ...given) => {
    const next = (at) =>
      at < hooks[name].length ? hooks[name][at](async () => next(at + 1), ...given) : ran();
    await next(0);
  };
  const runTest = async (name, outcomes) => {
    const task = { name, result: { state: 'run' } };
    // `meta` before 0.30.
    const context = version < 0.3 ? { meta: task } : { task };
    const finish = async () => {
      for (const hook of (task.onFinished ?? []).splice(0).reverse()) await hook();
    };
    for (const [retry, outcome] of outcomes.entries()) {
      await around(
        'aroundEach',
        async () => {
          for (const hook of hooks.beforeEach) await hook(context, suite);
          log.push(`${name} ${outcome}`);
          task.result.state = outcome;
          for (const hook of [...hooks.afterEach].reverse()) await hook(context, suite);
          if (version >= 2.1) await finish();
        },
        context,
      );
      if (retry + 1 < outcomes.length) task.result.state = 'run';
    }
    if (version >= 1.3 && version < 2.1) await finish();
  };
  await around(
    'aroundAll',
    async () => {
      const returned = [];
      for (const hook of hooks.beforeAll) returned.push(await hook(file));
      await runTest('one', ['pass']);
      await runTest('two', ['fail', 'pass']);
      for (const hook of [...hooks.afterAll].reverse()) await hook(file);
      for (const hook of returned) await hook?.();
    },
    file,
  );
  file.result.state = 'pass';
  file.result.duration = 1;
  assert.deepEqual(Object.keys(file.result), ['state', 'duration']);
  return log;
}

const expected = [
  ...['one starts', 'before', 'one pass', 'after', 'one ends: pass'],
  ...['two starts', 'before', 'two fail', 'after', 'two ends: fail'],
  ...['two starts', 'before', 'two pass', 'after', 'two ends: pass'],
  ...['after all', 'file settles', 'file over: pass'],
];

for (const version of ['4.1', '2.1', '2.0', '1.2', '0.29'])
  test(`Vitest ${version}: a test starts before its hooks and ends after them, and so does its file`, async () => {
    assert.deepEqual(await told(Number(version)), expected);
  });

test('a test that is left out as it starts has no end', async () => {
  const hooks = {};
  const left = new Error('left out');
  const ended = [];
  follow(
    {},
    { on: (name, hook) => (hooks[name] = hook) },
    {
      starts(task) {
        if (task.name === 'left out') throw left;
      },
      ends: (task) => ended.push(task.name),
      over() {},
    },
  );
  const task = (name) => ({ task: { name, result: { state: 'run' } } });
  hooks.beforeEach(task('runs'));
  // One that ends itself has no hook after it before Vitest 3: the next one's
  // start does not end it, whatever has run in between.
  assert.throws(() => hooks.beforeEach(task('left out')), left);
  hooks.afterEach();
  assert.deepEqual(ended, []);
});
