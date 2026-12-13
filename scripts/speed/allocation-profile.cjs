// Profile allocation sites, including objects already reclaimed by GC.
// Only profiling jobs load this file, after every ordinary timed command.
const fs = require('node:fs');
const {join} = require('node:path');
const session = new (require('node:inspector').Session)();
session.connect();
const dest=process.env.SPEED_HEAP_OUTPUT;
session.post('HeapProfiler.startSampling', {
  samplingInterval: 65536,
  includeObjectsCollectedByMajorGC: true,
  includeObjectsCollectedByMinorGC: true,
}, (error) => {if(error)throw error});
process.once('exit',()=>{
  session.post('HeapProfiler.stopSampling',{},(error, result)=>{
    if(error)throw error;
    const rows=[];
    function visit(node, path, owner){
      const f=node.callFrame;
      const label=[f.functionName||'(anonymous)',f.url.split('/').slice(-2).join('/')+':'+(f.lineNumber+1)].join(' ');
      if(f.url.includes('/.supercov/node_modules/'))owner=label;
      if(node.selfSize>0)rows.push([node.selfSize,label,owner,path]);
      for(const child of node.children)visit(child,label,owner);
    }
    visit(result.profile.head,'','');
    fs.writeFileSync(join(dest,require('node:crypto').randomUUID()+'.alloc'),JSON.stringify(rows),{flag:'wx'});
  });
});
