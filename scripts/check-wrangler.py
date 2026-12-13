from pathlib import Path
import tempfile, os, subprocess as sp, sys, json, signal, time, threading
import urllib.request as http
from urllib.error import HTTPError

def observe():
    root = Path.cwd()
    cfg = Path(tempfile.mkdtemp())
    (cfg / 'wrangler.toml').write_text('name = "test-watches"\nmain = "entry.mjs"\ncompatibility_date = "2026-09-01"\n[[durable_objects.bindings]]\nname = "SESSION"\nclass_name = "Session"\n[[migrations]]\ntag = "v1"\nnew_sqlite_classes = ["Session"]\n')
    bundle = root / 'build/index.js'
    if not bundle.is_file(): bundle = root / 'build/worker/shim.mjs'
    assert bundle.is_file(),list((root/'build').rglob('*'))
    print('Watching',bundle,flush=True)
    (cfg / 'entry.mjs').write_text('import worker from ' + json.dumps(str(bundle)) + ';\n' + (root/'source.js').read_text())
    def get(path):
        try:
            data = b'' if path in ('wait', 'start') else None
            with http.urlopen('http://127.0.0.1:8787/' + path, data=data, timeout=40) as r:
                return r.status, r.read().decode()
        except HTTPError as err:
            return err.code, str(err)
        except OSError as err:
            return 0, str(err)

    proc = sp.Popen(['wrangler', 'dev', '-c', 'wrangler.toml', '--local', '--ip', '127.0.0.1', '--port', '8787', '--inspector-port', '9255'], cwd=cfg, start_new_session=True)
    try:
        for i in range(120):
            if get('ready') == (200,'empty') and get('status') == (200,'empty'): break
            assert proc.poll() is None
            time.sleep(.25)
        else: raise TimeoutError('no startup')
        assert get('start') == (200, 'active')
        pending = []
        t = threading.Thread(target=lambda:pending.append(get('wait')))
        t.start()
        for i in range(50):
            if get('pending') == (200,'yes'): break
            time.sleep(.1)
        else: raise TimeoutError('no active state')
        time.sleep(1)
        (root/'active').touch()
        t.join()
        time.sleep(4)
        print('OBSERVATION',os.environ['BUILD_MODE'], json.dumps(dict(state=get('status'), response=pending, writes=(root/'writes').read_text().count('x'))),flush=True)
    finally:
        if proc.poll() is None: os.killpg(proc.pid,signal.SIGTERM)
        proc.wait(timeout=20)

def run(binary):
    root = Path(tempfile.mkdtemp(dir=Path.cwd().parent))
    os.environ.update(SUPERCOV_MUTANTS="1", PROBE=str(Path(__file__).resolve()), WRANGLER_SEND_METRICS="false")
    os.chdir(root)
    sp.run(['git','init','-q'],check=True)
    for folder in ('src','tests','build'):Path(folder).mkdir()
    Path('Cargo.toml').write_text('[package]\nname="watch"\nversion="0.1.0"\nedition="2021"\n[lib]\ncrate-type=["cdylib","rlib"]\n[dependencies]\nworker="0.8"\n[workspace]\n')
    Path('src/lib.rs').write_text('use worker::*;\n#[event(fetch)]\nasync fn fetch(_request: Request, _env: Env, _ctx: Context) -> Result<Response> {\n    Response::ok("empty")\n}\n')
    Path('wrangler.toml').write_text('name = "test-watches"\nmain = "build/index.js"\n[build]\ncommand = "worker-build --release"\n')
    Path('source.js').write_text('''
import { DurableObject } from 'cloudflare:workers';
const sessions = new Map();
let holding = false;
export default class extends worker {
  async fetch(r) {
    if (new URL(r.url).pathname === '/ready') return super.fetch(r);
    return this.env.SESSION.getByName('counter').fetch(r);
  }
}
export class Session extends DurableObject { async fetch(r) {
  const path = new URL(r.url).pathname;
  if (path === '/start') sessions.set(this.ctx.id.toString(), 'active');
  if (path === '/pending') return new Response(holding ? 'yes' : 'no');
  if (path === '/wait') {
    holding = true;
    await new Promise(resolve => setTimeout(resolve,15000));
    return new Response(null,{status:204});
  }
  return new Response(sessions.get(this.ctx.id.toString()) || 'empty');
}};
''')
    Path('tests/watch.rs').write_text('''
use std::{fs, path::Path, process::Command, thread, time::Duration};

fn publish() {
    use std::io::Write;
    let path = std::env::temp_dir().join(std::env::var("SUPERCOV_RUN_ID").unwrap());
    let guard = fs::File::create(path.with_extension("lock")).unwrap();
    guard.lock().unwrap();
    if path.exists() { return; }
    fs::create_dir_all("build").unwrap();
    let started = std::time::Instant::now();
    assert!(Command::new("worker-build").arg("--release").status().unwrap().success());
    println!("Build duration {:?}",started.elapsed());
    let bundle = "build/index.js";
    if std::env::var("BUILD_MODE").unwrap() == "changed" {
        let n = if Path::new("writes").exists() { 2 } else { 1 };
        writeln!(fs::OpenOptions::new().append(true).open(bundle).unwrap(), ";globalThis.generation = {n};").unwrap();
    }
    Command::new("sha256sum").arg(bundle).status().unwrap();

    fs::OpenOptions::new().create(true).append(true).open("writes").unwrap().write_all(b"x").unwrap();
    fs::write(path,"ready").unwrap();
}
#[test]
fn serve() {
    publish();
    assert!(Command::new("python3").arg(std::env::var("PROBE").unwrap()).status().unwrap().success());
}
#[test]
fn concurrent() {
    for _ in 0..1500 {
        if Path::new("active").exists() { publish(); return; }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("worker never became active");
}
''')
    sp.run([binary, '--','cargo','test','--test','watch','--','--test-threads=4','--exact','serve','concurrent','--nocapture'],check=True,timeout=780)

if len(sys.argv)>1:run(sys.argv[1])
else:observe()
