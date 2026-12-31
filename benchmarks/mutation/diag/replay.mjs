import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import assert from 'node:assert/strict';
import { resolve, relative } from 'node:path';
const trial=Number(process.argv[2]);
const edits=JSON.parse(readFileSync(new URL('edits.json',import.meta.url)));
const dir=resolve(process.env.RUNNER_TEMP,'hono-results');
mkdirSync(dir,{recursive:true});
const run=(label,logger=false)=>{
 const output=dir+'/'+label+'.json';
 const result=spawnSync('node_modules/.bin/vitest',['run','--config','vitest.bench.config.ts',...(logger?['src/middleware/logger/index.test.ts']:[]),'--reporter=json','--outputFile='+output],{encoding:'utf8',timeout:150000});
 writeFileSync(dir+'/'+label+'.log',(result.stdout??'')+(result.stderr??''));
 if(result.error)throw result.error;
 assert.ok(result.status===0||result.status===1);
 const report=JSON.parse(readFileSync(output,'utf8'));
 const rows=report.testResults.flatMap(s=>s.assertionResults.map(a=>[relative(process.cwd(),s.name),a.fullName,a.status])).sort();
 assert.equal(rows.length,report.numTotalTests);
 assert.equal(rows.filter(t=>t[2]==='failed').length,report.numFailedTests);
 assert.equal(result.status===0,report.numFailedTests===0);
 console.log(label,report.numPassedTests,report.numFailedTests,report.numPendingTests);
 return {label,passed:report.numPassedTests,skipped:report.numPendingTests,failed:rows.filter(t=>t[2]==='failed'),rows};
};
const results=[];
const edited=(i,label,logger=false)=>{
 const {file,start,end,before,after}=edits[i];
 const src=readFileSync(file,'utf8');
 assert.equal(src.slice(start,end),before);
 try {
   writeFileSync(file,src.slice(0,start)+after+src.slice(end));
   return run(label,logger);
 } finally {
   writeFileSync(file,src);
 }
};
const logger=trial===3;
const control=run('initial',logger);
assert.equal(control.failed.length,0);
if(!logger)assert.deepEqual([control.passed,control.skipped],[5010,101]);
const record=(r,id)=>{
 const {rows,...counts}=r;
 assert.deepEqual(rows.map(t=>t.slice(0,2)),control.rows.map(t=>t.slice(0,2)));
 results.push({...counts,id});
 writeFileSync(dir+'/observations.json',JSON.stringify(results,null,2));
};
record(control,null);
if(logger){
 const i=edits.findIndex(e=>e.file==='src/utils/url.ts');
 for(let n=0;n<24;n++){
   const pair=[()=>record(run('control-'+n,true),null),()=>record(edited(i,'changed-'+n,true),edits[i].id)];
   if(n%2)pair.reverse();
   for(const action of pair)action();
 }
}else{
 const order=edits.map((_,i)=>(i+trial*4)%edits.length);
 for(const i of order){
  record(edited(i,'edit-'+i),edits[i].id);
  record(run('control-'+i),null);
 }
}
