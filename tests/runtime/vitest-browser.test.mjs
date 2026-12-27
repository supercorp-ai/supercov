import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';

const adapter = resolve(
  import.meta.dirname,
  '../../runtime/javascript/vitestBrowser.mjs',
);

/**
 * Runs a file of two tests through the browser's setup file, with work before,
 * between and after them, and gives what it sent: whose it is, and the work.
 * `vitest` is the source of what that Vitest exports, and of `run(task,
 * bodies)`, a test's attempts, and `over()`, which do what its runner does.
 */
function sentBy(vitest) {
  const child = spawnSync(
    process.execPath,
    [
      '--experimental-vm-modules',
      '--input-type=module',
      '--eval',
      `
 import {readFileSync} from 'node:fs';
 import {SourceTextModule,SyntheticModule,createContext} from 'node:vm';
 import {webcrypto} from 'node:crypto';
 const sent=[];let hits=['module import'],scope;
 const context=createContext({console,crypto:webcrypto,TextEncoder});
 function mock(values){return new SyntheticModule(Object.keys(values),function(){for(const [k,v] of Object.entries(values))this.setExport(k,v)},{context});}
 const file={id:'file-a',name:'widget.test.tsx',projectName:'browser'};
 ${vitest}
 const runtime=mock({coverageSnapshot:()=>({hits:[...hits],decisions:[]}),activateCoverageScope:s=>scope=s,resetCoverage:()=>{hits=[]},setActiveMutant:()=>{},takeNodeAssertionPhases:()=>[]});
 const channel=mock({commands:{__supercovEvidence:async({testId,role,scope:of,retry,status,runtime:[{hits}]})=>{sent.push({testId,role,of:of?.attemptId.endsWith('-'+retry)?of.testId:undefined,retry,status,hits:[...hits]});}}});
 await channel.link(()=>{});await channel.evaluate();
 const module=new SourceTextModule(readFileSync(${JSON.stringify(adapter)},'utf8'),{context,importModuleDynamically:async()=>channel});
 await module.link(id=>id==='vitest'?mock(exported):runtime);await module.evaluate();
 const task=name=>({id:name,file,name,result:{state:'run'}});
 await run(task('first'),[()=>{hits.push('first body');return 'pass';}]);
 hits.push('a later beforeAll');
 await run(task('second'),[()=>{hits.push('failed once');return 'fail';},()=>{hits.push('second body');return 'pass';}]);
 hits.push('an afterAll');await over();
 console.log(JSON.stringify(sent));
 `,
    ],
    { encoding: 'utf8', timeout: 10000 },
  );
  assert.equal(child.status, 0, child.stderr || child.stdout);
  return JSON.parse(child.stdout);
}

const files = (id, hits) => ({ testId: `vitest:file-a:${id}`, role: 'setup', retry: 0, status: 'passed', hits });
const attempt = (id, retry, status, hits) => ({ testId: `vitest:${id}`, of: `vitest:${id}`, retry, status, hits });
const expected = [
  files('setup', ['module import']),
  attempt('first', 0, 'passed', ['first body']),
  files('between:1', ['a later beforeAll']),
  attempt('second', 0, 'failed', ['failed once']),
  attempt('second', 1, 'passed', ['second body']),
  files('after', ['an afterAll']),
];

test('a browser test has its own work, and its file what runs around them', () => {
  assert.deepEqual(
    sentBy(`
 const hooks={};
 const suite={on:(name,hook)=>{hooks[name]=hook;}};
 const exported={aroundEach(){},TestRunner:{getCurrentSuite:()=>suite}};
 async function run(task,bodies){
  for(const body of bodies){task.result.state='run';await hooks.aroundEach(async()=>{task.result.state=body();},{task});}
 }
 const over=()=>hooks.aroundAll(async()=>{},file);
 `),
    expected,
  );
});

test('the same before Vitest 4.1, which has no hook around a test', () => {
  assert.deepEqual(
    sentBy(`
 let before,after;
 const exported={beforeEach:hook=>{if(hook.length)throw new Error('a hook that names a parameter gets fixtures');before=hook;},afterAll:hook=>after=hook};
 // Before 2.1 what is to run after a test runs after its last attempt alone.
 async function run(task,bodies){
  const finished=[];
  for(const body of bodies){task.result.state='run';await before({task,onTestFinished:hook=>finished.unshift(hook)});task.result.state=body();}
  for(const hook of finished)await hook();
 }
 const over=()=>after();
 `),
    expected,
  );
});
