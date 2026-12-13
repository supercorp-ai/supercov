'use strict';
// Observe the whole worker, including setup and project imports. All results
// are still provided by the runner. No results of a previous worker are used.
const worker = /\/(?:vitest\/dist\/workers\/(?:vmF|f)orks|tinypool\/dist\/entry\/process)\.js$/;
if (worker.test(process.argv[1])) observe();

function observe() {
  const { performance } = require('node:perf_hooks');
  const now = performance.now.bind(performance);
  const { writeFileSync } = require('node:fs');
  const { createHash, randomUUID } = require('node:crypto');
  const { join } = require('node:path');
  const file = join(process.env.SPEED_MODULE_DIR, randomUUID() + '.json');
  const calls = [], scripts = [], states = new Set();
  const vm = require('node:vm');
  const define = Object.defineProperty;
  Object.defineProperty = function (target, key, desc) {
    const out = define(target, key, desc);
    if (key === '__vitest_worker__' && desc?.value?.rpc && !states.has(desc.value)) {
      const state = desc.value;
      states.add(state);
      const project = state.config.name || state.ctx?.projectName || '';
      const mode = state.environment?.transformMode || state.environment?.name;
      const rpc = state.rpc;
      state.rpc = new Proxy(rpc,{
        get(target, prop, receiver) {
          const method = Reflect.get(target,prop,receiver);
          if (!['fetch','fetchWarmModules','resolveId','transform','getSourceMap'].includes(prop)) return method;
          return new Proxy(method,{
            apply(fn, self, args) {
              const start = now();
              const promise = Reflect.apply(fn,self,args);
              promise.then(result=>{
                const end = now();
                const key = [project, mode, prop, ...args.slice(0,4)];
                const ref = result?.externalize || result?.tmp || result?.id;
                calls.push([start,end,key,ref ?? null,prop==='fetchWarmModules'?Object.keys(result || {}).length:0]);
              },()=>{ calls.push([start,now(),[project,mode,prop,args[0]],false,0]); });
              return promise;
            }
          });
        }
      });
    }
    return out;
  };
  let depth = 0;
  function watch(fn) {
    return new Proxy(fn,{
      apply(target,self,args) {
        const [code,options] = args;
        if (depth || typeof code !== 'string' || !code.startsWith("'use strict';async (")) return Reflect.apply(target,self,args);
        depth++;
        const start = now();
        try {
          return Reflect.apply(target,self,args);
        } finally {
          const end = now();
          depth--;
          const digest = createHash('sha256').update(code,'utf16le').digest('hex');
          const comment = code.lastIndexOf('//# sourceMappingURL=data:');
          scripts.push([start,end,options?.filename,options?.columnOffset,options?.lineOffset,digest,code.length,comment<0?0:code.length-comment,now()]);
        }
      }
    });
  }
  let run = watch(vm.runInThisContext);
  define(vm,'runInThisContext',{
    get() {return run;}, set(next) {run=watch(next);}, configurable:true,enumerable:true
  });
  let saved = false;
  function save() {
    if (saved && !calls.length && !scripts.length) return;
    writeFileSync(file, JSON.stringify({calls,scripts,states:states.size,files:[...states].map(s=>s.filepath)}));
    saved = true;
  }
  // Some pools let a worker exit on disconnect and others terminate it.
  process.on('exit',save);
  process.on('disconnect',save);
  const send=process.send;
  if (send) process.send=function (msg,...rest) {
    if (msg && (msg.__tinypool_worker_response__ || msg.__vitest_worker_response__ && (msg.type==='testfileFinished'||msg.type==='finished') || msg.taskId != null && ('result' in msg || 'error' in msg))) save();
    return Reflect.apply(send,this,[msg,...rest]);
  };
}
