'use strict';
// Diagnostic only. Apply thresholds at child startup. The runner, module
// graph, fork count, optimization tiers and instrumentation stay the same.
const worker = /\/(?:vitest\/dist\/workers\/(?:vmF|f)orks|tinypool\/dist\/entry\/process)\.js$/;
const flags = ['--invocation-count-for-turbofan=30000','--invocation-count-for-maglev=4000'];
if (worker.test(process.argv[1])) {
  if (!flags.every(flag => process.execArgv.includes(flag))) throw Error('missing compiler settings');
  require('node:fs').appendFileSync(process.env.SPEED_FORK_LOG, JSON.stringify([process.argv[1], process.execArgv.filter(f=>flags.includes(f))])+'\n');
}
if (/\/vitest(?:\.m?js)?$/.test(process.argv[1])) {
  const proto = require('node:child_process').ChildProcess.prototype;
  const original = proto.spawn;
  proto.spawn = function (options) {
    if (options.file === process.execPath && options.args.some(a => worker.test(a))) {
      options = { ...options, args: [options.args[0], ...flags, ...options.args.slice(1)] };
    }
    return original.call(this, options);
  };
}
