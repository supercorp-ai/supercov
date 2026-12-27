const fs=require('fs'),os=require('os'),path=require('path');
const R=fs.readFileSync(process.argv[2],'utf8').trim().split('\n').map(JSON.parse);
const size={};for(const r of R){for(const k in r)size[k]=(size[k]||0)+JSON.stringify(r[k]).length;for(const t of r.runtime)for(const k in t)if(k!=='log')size['rt.'+k]=(size['rt.'+k]||0)+JSON.stringify(t[k]).length;else for(const j in t.log)size['log.'+j]=(size['log.'+j]||0)+JSON.stringify(t.log[j]).length}
console.log(R.length,'records, bytes each:',Object.fromEntries(Object.entries(size).map(([k,v])=>[k,Math.round(v/R.length)])));
console.log('distinct modules',new Set(R.flatMap(r=>r.runtime.map(t=>t.log?.modules))).size);
const slim=R.map(r=>({...r,runtime:r.runtime.map(t=>({...t,log:{...t.log,modules:'1'}}))}));
const lines=R.map(r=>JSON.stringify(r)+'\n'),sl=slim.map(r=>JSON.stringify(r)+'\n');
const d=fs.mkdtempSync(path.join(os.tmpdir(),'rb-'));let n=0;
const T={stringify:()=>R.forEach(r=>JSON.stringify(r)),stringifySlim:()=>slim.forEach(r=>JSON.stringify(r)),
append:()=>{const p=d+'/'+n++;lines.forEach(l=>fs.appendFileSync(p,l,{mode:0o600}))},appendSlim:()=>{const p=d+'/'+n++;sl.forEach(l=>fs.appendFileSync(p,l,{mode:0o600}))},
held:()=>{const h=fs.openSync(d+'/'+n++,'a');lines.forEach(l=>fs.writeSync(h,l));fs.closeSync(h)},heldSlim:()=>{const h=fs.openSync(d+'/'+n++,'a');sl.forEach(l=>fs.writeSync(h,l));fs.closeSync(h)},
one:()=>fs.writeFileSync(d+'/'+n++,lines.join(''))};
// The first pass counts: a run writes its records once, in code not yet compiled.
for(const[k,f]of Object.entries(T)){const a=[];for(let i=0;i<9;i++){const s=performance.now();f();a.push(performance.now()-s)}console.log(k.padEnd(14),'first',a[0].toFixed(2),'then',a.sort((x,y)=>x-y)[4].toFixed(2),'ms')}
fs.rmSync(d,{recursive:true});
