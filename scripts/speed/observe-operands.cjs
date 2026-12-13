// Independent observer for the untimed comparison only. Keep the original
// value (including objects and undefined) and never retain its reference.
const append = require('node:fs').appendFileSync;
const path = process.env.WITNESS_LOG;
const seen = new Set();
const partial = Object.create(null);
globalThis.__observeOperand = (label, index, width, value) => {
  const task = globalThis.__vitest_worker__?.current;
  if (!path || task?.type !== 'test') return value;
  let vector = '';
  if (width) {
    // All multi-condition examples in this study are conjunctions.
    vector = (index === 0 ? '' : partial[label]) + (value ? '1' : '0');
    if (value && index + 1 < width) {
      partial[label] = vector;
      return value;
    }
    vector = vector.padEnd(width, '-');
  }
  const key = 'vitest:' + task.id + ' ' + label + ' ' + (vector || 'hit');
  if (!seen.has(key)) {
    seen.add(key);
    append(path, key + '\n');
  }
  return value;
};

// Observe table consultations separately from time measurements.
if (process.env.OBSERVER_REFERENCES) {
  const fs = require('node:fs');
  const exists = fs.existsSync;
  fs.existsSync = function (file) {
    const found = Reflect.apply(exists, this, arguments);
    if (found && file === globalThis.__vitest_worker__?.providedContext?.__supercov_vite_files__)
      append(process.env.OBSERVER_REFERENCES, process.pid + '\n');
    return found;
  };
  require('node:module').syncBuiltinESMExports();
}
