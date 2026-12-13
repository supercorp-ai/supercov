const fs=require("node:fs");
const path=require("node:path");
const {spawn}=require("node:child_process");
const assert=require("node:assert/strict");
const {setTimeout:pause}=require("node:timers/promises");
const cli=path.join(process.cwd(),"node_modules","@playwright","test","cli.js");
async function run(separate){
  const dir=fs.mkdtempSync(path.join(process.cwd(),"reporter-"));
  function write(name,text){fs.writeFileSync(path.join(dir,name),text)}
  write("playwright.config.cjs",`module.exports={
    testDir: ".",
    outputDir: ${separate?'"test-results/"+process.env.SLOT_PORT':'"test-results"'},
    reporter:"line",
    globalSetup:require.resolve('./barrier.cjs')
  }`);
  write("slot.spec.cjs",`const {test}=require("@playwright/test");test("works",()=>{});`);
  write("barrier.cjs",`const fs=require('node:fs');
module.exports=async function(){
  if(process.env.SLOT_PORT==='2'){
    fs.writeFileSync('cleared','');
    for(let i=0;i<1000;i++){
      if(fs.existsSync('finished'))return;
      await new Promise(resolve=>setTimeout(resolve,20));
    }
    throw Error('first slot never finished');
  }
};`);
  write("hold.cjs",`const fs=require('node:fs');
const original=fs.promises.writeFile;
fs.promises.writeFile=async function(file,...rest){
  if(String(file).endsWith('/.last-run.json')){
    fs.writeFileSync('writing','');
    for(let i=0;i<1000&&!fs.existsSync('cleared');i++)await new Promise(resolve=>setTimeout(resolve,20));
    if(!fs.existsSync('cleared'))throw Error('second slot never cleared');
  }
  return Reflect.apply(original,this,[file,...rest]);
};`);
  function start(slot){
    const args=slot===1?['-r','./hold.cjs',cli,'test']:[cli,'test'];
    const child=spawn(process.execPath,args,{cwd:dir,env:{...process.env,SLOT_PORT:String(slot)}});
    let text='';
    for(const pipe of [child.stdout,child.stderr])pipe.on('data',data=>{text+=data});
    return new Promise(resolve=>child.on('close',status=>resolve({status,text})));
  }
  const first=start(1);
  for(let i=0;i<1000&&!fs.existsSync(path.join(dir,'writing'));i++)await pause(20);
  assert.ok(fs.existsSync(path.join(dir,'writing')));
  const second=start(2);
  const a=await first;
  write('finished','');
  const b=await second;
  console.log({separate,first:a.status,second:b.status,missing:/ENOENT.*\.last-run\.json/.test(a.text)});
  assert.equal(b.status,0,b.text);
  if(separate){
    assert.equal(a.status,0,a.text);
    for(const slot of [1,2])assert.equal(JSON.parse(fs.readFileSync(path.join(dir,"test-results",String(slot),".last-run.json"))).status,'passed');
  }else{
    assert.equal(a.status,1,a.text);
    assert.match(a.text,/ENOENT.*\.last-run\.json/);
  }
}
(async()=>{for(const separate of [false,true,true,true])await run(separate)})().catch(err=>{console.error(err);process.exitCode=1});

