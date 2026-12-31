import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {appendFileSync, readdirSync, existsSync} from 'node:fs';
import {resolve, join} from 'node:path';
import {readArchive} from './scripts/speed/archive.mjs';
import {unpacked} from "./scripts/speed/snapshot-events.mjs";
const selected = ['tests/quick.rs::indexing','src/lib.rs::map::tests::swap_remove_index'];
const point = 'rs:decision:8d8dfc73f86e8849e5f23ef6';
const body = 'rs:statement:fe8425c58f4c3a492f681471';
const equal = 'rs:function:03f4f26ba9829415cfcad90d';
const runs = d => existsSync(d) ? readdirSync(d).filter(f=>f.startsWith('run_')) : [];
for (let round=0;round<24;round++) {
  for (const variant of round%2 ? ['supercov','before'] : ['before','supercov']) {
    const cwd=resolve(process.env.RUNNER_TEMP,'work-'+variant);
    const dir=join(cwd,'.supercov/runs');
    const old=new Set(runs(dir));
    const binary=resolve(process.env.RUNNER_TEMP,'bin',variant);
    const cmd=spawnSync(binary,['--','cargo','test','--tests'],{cwd,encoding:'utf8',maxBuffer:10485760});
    if (cmd.status) console.error(cmd.stderr.slice(-2500));
    assert.equal(cmd.status,0);
    const fresh=runs(dir).filter(id=>!old.has(id));
    assert.equal(fresh.length,1);
    const entries=readArchive(join(dir,fresh[0],'evidence.raw.gz'));
    const manifest=JSON.parse(entries.find(e=>e.path==='manifest.json').bytes);
    assert.ok(manifest.decisions.some(d=>d.id===point&&d.line===187));
    for (const id of [body,equal]) assert.ok(manifest.points.some(p=>p.id===id));
    const results=entries.filter(e=>e.path.startsWith('results/')&&e.path.endsWith('/mcdc.json')).flatMap(e=>JSON.parse(e.bytes));
    assert.equal(results.length,111);
    const rows=selected.map(t=>{
      const found=results.filter(r=>r.test===t);
      assert.equal(found.length,1);
      assert.equal(found[0].status,'passed');
      return found[0].runtime.map(unpacked);
    });
    const covered=(i,k)=>rows[i].some(s=>s.hits.includes(k));
    const vector=rows[0].some(s=>s.decisions.some(d=>d.id===point&&d.vectors.some(v=>v.outcome===true&&v.values.length===1&&v.values[0]===true)));
    const zero=covered(0,point+':outcome:true');
    assert.equal(zero,covered(0,body));
    assert.equal(zero,vector);
    const states=results.reduce((r,x)=>{r[x.status]=(r[x.status]||0)+1;return r;},{});
    const result={variant,round,states,zero,body:covered(0,body),vector,equality:covered(1,equal)};
    appendFileSync('samples.jsonl',JSON.stringify(result)+'\n');
    console.log(JSON.stringify(result));
  }
}
import {readFileSync,writeFileSync} from 'node:fs';
for (const project of ['serde','url']) {
 const file=project==='serde'?'src/value/mod.rs':'url/src/parser.rs';
 const args=project==='serde'?[]:['--package','url'];
 const source=resolve(process.env.RUNNER_TEMP,project+'-a',file);
 const original=readFileSync(source,'utf8');
 const dirs=['a','b'].map(s=>resolve(process.env.RUNNER_TEMP,project+'-'+s));
 const variants=['before','supercov'];
 for(let cycle=0;cycle<2;cycle++) {
  for(const cwd of dirs) writeFileSync(join(cwd,file),original);
  for(const [stage,count] of [['fill',2],['warm',20],['edited',12]]) {
   for(let round=0;round<count;round++) {
    if(stage==='edited'){
     Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,1000);
     for(const cwd of dirs)writeFileSync(join(cwd,file),original+'\n#[allow(dead_code)]\nfn supercov_edited() -> u32 {\n    '+(round+cycle*count)+'\n}\n');
    }
    const summaries=[];
    for(const i of round%2?[1,0]:[0,1]){
     const variant=variants[i], slot=i^cycle;
     const cwd=dirs[slot],dir=join(cwd,'.supercov/runs');
     const old=new Set(runs(dir));
     const binary=resolve(process.env.RUNNER_TEMP,'bin',variant);
     const start=process.hrtime.bigint();
     const cmd=spawnSync(binary,['--','cargo','test',...args,'--tests'],{cwd,encoding:'utf8',maxBuffer:10485760});
     const ms=Number(process.hrtime.bigint()-start)/1e6;
     if(cmd.status)console.error(cmd.stderr.slice(-2500));
     assert.equal(cmd.status,0);
     const fresh=runs(dir).filter(id=>!old.has(id));
     assert.equal(fresh.length,1);
     const entries=readArchive(join(dir,fresh[0],'evidence.raw.gz'));
     const results=entries.filter(e=>e.path.startsWith('results/')&&e.path.endsWith('/mcdc.json')).flatMap(e=>JSON.parse(e.bytes));
     assert.equal(results.length,project==='serde'?138:66);
     const states=results.reduce((r,x)=>{r[x.status]=(r[x.status]||0)+1;return r;},{});
     const row={project,variant,stage,cycle,slot,round,ms,states};
     summaries.push(results.map(x=>[x.test,x.status]).sort());
     if(project==='serde'){
      const records=results.filter(e=>e.test==='tests/test.rs::test_deserialize_from_stream');
      assert.equal(records.length,1);
      const x=records[0];
      row.events=x.runtime.flatMap(s=>unpacked(s).events.map(({type,id,environment,vector,phaseId})=>{
       const phase=x.phases.find(p=>p.id===phaseId);
       return {type,id,environment,vector,phaseId:phase?[phase.operation,phase.source]:phaseId};
      }));
     }
     appendFileSync('samples.jsonl',JSON.stringify(row)+'\n');
    }
    assert.deepEqual(...summaries);
   }
  }
 }
}
