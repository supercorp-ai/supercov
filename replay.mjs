import {gunzipSync} from "node:zlib";
function packed(file) {
 const data=gunzipSync(readFileSync(file));
 for(let pos=data.indexOf(10)+1;pos<data.length;){
  const n=data.readUInt32BE(pos);
  pos+=4;
  const entry=JSON.parse(data.subarray(pos,pos+n).toString());
  if(entry.path==='result-ids.json') return true;
  pos+=n+entry.bytes;
 }
 return false;
}
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {appendFileSync, readdirSync, existsSync} from 'node:fs';
import {resolve, join} from 'node:path';
import {readArchive} from './scripts/speed/archive.mjs';
import {unpacked} from "./scripts/speed/snapshot-events.mjs";
const runs = d => existsSync(d) ? readdirSync(d).filter(f=>f.startsWith('run_')) : [];
import {readFileSync,writeFileSync} from 'node:fs';
import {statSync} from 'node:fs';
const cases={
  "bytes": [
    "src/bytes.rs",
    158
  ],
  "serde-json": [
    "src/value/mod.rs",
    138
  ],
  "semver": [
    "src/lib.rs",
    34
  ],
  "indexmap": [
    "src/util.rs",
    111
  ],
  "url": [
    "url/src/parser.rs",
    66
  ]
};
for (const [project,[file,countTests]] of Object.entries(cases)) {
 const args=project==='url'?['--package','url']:[];
 const source=resolve(process.env.RUNNER_TEMP,project+'-a',file);
 const original=readFileSync(source,'utf8');
 const dirs=['a','b'].map(s=>resolve(process.env.RUNNER_TEMP,project+'-'+s));
 const variants=['before','supercov'];
 for(let cycle=0;cycle<2;cycle++) {
  for(const cwd of dirs) writeFileSync(join(cwd,file),original);
  for(const [stage,count] of [['fill',2],['warm',12],['edited',12]]) {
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
     assert.equal(results.length,countTests);
     const states=results.reduce((r,x)=>{r[x.status]=(r[x.status]||0)+1;return r;},{});
     const row={project,variant,stage,cycle,slot,round,ms,states};
     summaries.push(results.map(x=>[x.test,x.status]).sort());
     const timing = cmd.stderr.split('\n').find(line=>line.includes('[supercov] timings '));
     assert(timing);
     row.timing=Object.fromEntries([...timing.matchAll(/([a-z]+)=([0-9.]+)ms/g)].map(([,k,v])=>[k,Number(v)]));
     assert(Number.isFinite(row.timing.publication));
     row.size=statSync(join(dir,fresh[0],'evidence.raw.gz')).size;
     row.packed=packed(join(dir,fresh[0],'evidence.raw.gz'));
     const snapshots=results.flatMap(r=>r.runtime.map(unpacked));
     row.hits=snapshots.reduce((n,s)=>n+s.hits.length,0);
     row.events=snapshots.reduce((n,s)=>n+(s.events??[]).length,0);
     if(project==='indexmap'){
      row.selected=results.filter(x=>x.test.startsWith('tests/quick.rs::')).map(x=>[x.test,x.runtime.map(unpacked).map(s=>[s.hits,s.decisions])]);
     }
     appendFileSync('samples.jsonl',JSON.stringify(row)+'\n');
    }
    assert.deepEqual(...summaries);
   }
   console.log(project,cycle,stage);
  }
 }
}
