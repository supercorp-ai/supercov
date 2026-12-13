from pathlib import Path
import tempfile, os, subprocess as sp, sys, json, signal, time, threading
import urllib.request as http
from urllib.error import HTTPError

def observe():
    root = Path.cwd()
    cfg = Path(tempfile.mkdtemp())
    (cfg / 'wrangler.toml').write_text('name = "test-watches"\nmain = "entry.mjs"\ncompatibility_date = "2026-01-01"\n')
    (cfg / 'entry.mjs').write_text('export {default} from ' + json.dumps(str(root/'build/index.js')) + ';\n')
    def get(path):
        try:
            with http.urlopen('http://127.0.0.1:8787/' + path, timeout=30) as r:
                return r.status, r.read().decode()
        except HTTPError as err:
            return err.code, str(err)
        except OSError as err:
            return 0, str(err)

    proc = sp.Popen(['wrangler', 'dev', '--local', '--ip', '127.0.0.1', '--port', '8787', '--inspector-port', '9255'], cwd=cfg, start_new_session=True)
    try:
        for i in range(120):
            if get('status') == (200,'empty'): break
            assert proc.poll() is None
            time.sleep(.25)
        else: raise TimeoutError('no startup')
        pending = []
        t = threading.Thread(target=lambda:pending.append(get('wait')))
        t.start()
        for i in range(50):
            if get('status') == (200,'active'): break
            time.sleep(.1)
        else: raise TimeoutError('no active state')
        (root/'active').touch()
        t.join()
        time.sleep(2)
        print('OBSERVATION', json.dumps(dict(state=get('status'), response=pending, writes=(root/'writes').read_text().count('x'))),flush=True)
    finally:
        if proc.poll() is None: os.killpg(proc.pid,signal.SIGTERM)
        proc.wait(timeout=20)

def run(binary):
    root = Path(tempfile.mkdtemp())
    os.environ.update(PROBE=str(Path(__file__).resolve()), WRANGLER_SEND_METRICS="false")
    os.chdir(root)
    sp.run(['git','init','-q'],check=True)
    for folder in ('src','tests','build'):Path(folder).mkdir()
    Path('Cargo.toml').write_text('[package]\nname="watch"\nversion="0.1.0"\nedition="2021"\n[workspace]\n')
    Path('src/lib.rs').write_text('pub fn hello() -> u32 { 99 }\n')
    Path('wrangler.toml').write_text('name = "test-watches"\nmain = "build/index.js"\n[build]\ncommand = "worker-build --release"\n')
    Path('source.js').write_text('''
let state = 'empty';
export default { async fetch(r) {
  if (new URL(r.url).pathname === '/wait') {
    state = 'active';
    await new Promise(resolve => setTimeout(resolve,15000));
    return new Response(null,{status:204});
  }
  return new Response(state);
}};
''')
    Path('tests/watch.rs').write_text('''
use std::{fs, path::Path, process::Command, thread, time::Duration};

fn publish() {
    let path = std::env::temp_dir().join(std::env::var("SUPERCOV_RUN_ID").unwrap());
    let guard = fs::File::create(path.with_extension("lock")).unwrap();
    guard.lock().unwrap();
    if path.exists() { return; }
    fs::create_dir_all("build").unwrap();
    fs::copy("source.js","build/index.js").unwrap();
    use std::io::Write;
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
    for _ in 0..600 {
        if Path::new("active").exists() { publish(); return; }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("worker never became active");
}
''')
    sp.run([binary, '--','cargo','test','--test','watch','--','--test-threads=2','--nocapture'],check=True,timeout=140)

if len(sys.argv)>1:run(sys.argv[1])
else:observe()
