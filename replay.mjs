import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {appendFileSync, readdirSync, existsSync} from 'node:fs';
import {resolve, join} from 'node:path';
import {readArchive} from './scripts/speed/archive.mjs';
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
      return found[0].runtime;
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
