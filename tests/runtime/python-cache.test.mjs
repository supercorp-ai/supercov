import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';

const runtime = resolve(import.meta.dirname, '../../runtime/python');
const candidates = process.env.SUPERCOV_PYTHON ? [process.env.SUPERCOV_PYTHON] : ['python3.14', 'python3.13', 'python3.12', 'python3.11', 'python3.10', 'python3.9', 'python3'];
const python = candidates.find(p => spawnSync(p, ['-c', 'import sys; sys.exit(sys.version_info < (3, 9))']).status === 0);
const skip = python ? false : 'CPython 3.9+ is unavailable';
function run(script) {
  const result = spawnSync(python, ['-c', script, runtime], { encoding: 'utf8' });
  assert.equal(result.status, 0, result.stdout + result.stderr);
}

const fixture = `
import os, sys, json, tempfile, pathlib, subprocess
sys.path.insert(0, sys.argv[1])
import supercov_probes as probes
source = 'def choose(a, b):\\n    if a and b:\\n        return "yes"\\n    return "no"\\n'
def file_plan(name):
    return {"statements": [{"id": name + ':s', "start": [1,0], "end": [4,15], "lines": [1,4]}],
            "decisions": [{"id": name + ':d', "span": [[2,7],[2,14]], "outcomeTrue": name + ':t', "outcomeFalse": name + ':f',
                           "conditions": [{"span": [[2,7],[2,8]], "not": 0}, {"span": [[2,13],[2,14]], "not": 0}]}]}
def child(code, root, env):
    p = subprocess.run([sys.executable, '-c', code], cwd=root, env=env, text=True, capture_output=True)
    assert p.returncode == 0, (p.stdout, p.stderr)
    assert '[supercov]' not in p.stderr, p.stderr
    return p.stdout
`;

test('ordinary compilation stays plain and exported probes preserve condition semantics without the runtime', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary)
    names = ['compiled', 'explicit', 'loaded', 'exported']
    for name in names: (root / (name + '.py')).write_text(source)
    plan = root / 'plan.json'
    plan.write_text(json.dumps({'version': 1, 'root': str(root), 'files': {name + '.py': file_plan(name) for name in names}}))
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='cache', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    child('''import py_compile, importlib.machinery, importlib.util, marshal, pathlib
py_compile.compile('compiled.py', doraise=True)
py_compile.compile('explicit.py', cfile='explicit.pyc', doraise=True)
import importlib.abc, supercov_probes
assert isinstance(supercov_probes.ProbeFinder(supercov_probes._probing), importlib.abc.MetaPathFinder)
class CustomLoader(importlib.abc.SourceLoader):
    def get_filename(self, name): return str(pathlib.Path('loaded.py').resolve())
    def get_data(self, path): return pathlib.Path(path).read_bytes()
    def path_stats(self, path): return dict(mtime=pathlib.Path(path).stat().st_mtime, size=pathlib.Path(path).stat().st_size)
    def set_data(self, *args, **kwargs): raise AssertionError('probes escaped through a custom SourceLoader')
custom = {}; exec(CustomLoader().get_code('loaded'), custom)
assert custom['choose'](True, True) == 'yes'
code = importlib.machinery.SourceFileLoader('loaded', 'loaded.py').get_code('loaded')
namespace = {}; exec(code, namespace)
assert namespace['choose'](True, True) == 'yes'
assert not pathlib.Path(importlib.util.cache_from_source('loaded.py')).exists()
for path in [importlib.util.cache_from_source('compiled.py'), 'explicit.pyc']:
    data = pathlib.Path(path).read_bytes()
    assert b'supercov_probes' not in data, path
# An external consumer can persist compile()'s code itself. Its fallback
# must still preserve semantics without an installed Supercov module.
code = compile(pathlib.Path('exported.py').read_text(), str(pathlib.Path('exported.py').resolve()), 'exec')
pathlib.Path('exported.code').write_bytes(marshal.dumps(code))
''', root, env)
    child('''import compiled, loaded, marshal, pathlib, sys
from importlib.machinery import SourcelessFileLoader
explicit = SourcelessFileLoader('explicit', 'explicit.pyc').load_module()
namespace = {}; exec(marshal.loads(pathlib.Path('exported.code').read_bytes()), namespace)
namespace['bool'] = lambda value: False  # Source globals must not alter fallback truth conversion.
for choose in [compiled.choose, loaded.choose, explicit.choose, namespace['choose']]:
    assert [choose(a,b) for a,b in [(False,False),(False,True),(True,False),(True,True)]] == ['no','no','no','yes']
assert 'supercov_probes' not in sys.modules
''', root, plain)
    child('''import marshal, pathlib
namespace = {}; exec(marshal.loads(pathlib.Path('exported.code').read_bytes()), namespace)
assert namespace['choose'](True, True) == 'yes'
assert namespace['choose'](True, False) == 'no'
''', root, dict(plain, PYTHONPATH=sys.argv[1]))
`));

test('prepared plans load lazily, preserve numbering, invalidate on change and recover from truncated caches', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary); path = root / 'plan.json'
    plan = {'version': 1, 'root': str(root), 'files': {name + '.py': file_plan(name) for name in ['a','b']}, 'assertionSites': {'test_a.py': [3,4]}}
    path.write_text(json.dumps(plan))
    _, cold = probes.load_plan(str(path), 1)
    original = probes.index_plan
    probes.index_plan = lambda plan: (_ for _ in ()).throw(AssertionError('warm startup indexed the plan'))
    _, warm = probes.load_plan(str(path), 1)
    assert not warm.files.loaded and not warm.ids.loaded and not warm.decisions.loaded
    assert 'a.py' in warm.files and not warm.files.loaded
    assert warm.files['b.py'].__dict__ == cold.files['b.py'].__dict__
    assert set(warm.files.loaded) == {'b.py'}
    assert warm.sites['test_a.py'].__dict__ == cold.sites['test_a.py'].__dict__
    assert warm.layout() == cold.layout()
    probes.index_plan = original
    plan['files']['c.py'] = file_plan('c'); path.write_text(json.dumps(plan))
    _, changed = probes.load_plan(str(path), 1)
    assert changed.digest != cold.digest and len(changed.files) == 3
    for cache in root.glob('plan.json.*'): cache.write_bytes(b'bad')
    _, recovered = probes.load_plan(str(path), 1)
    assert recovered.layout() == changed.layout()
    for cache in root.glob('plan.json.*'): cache.unlink()
    original_temporary = probes._temporary
    def unwritable(path): raise PermissionError('read-only cache')
    probes._temporary = unwritable
    _, uncached = probes.load_plan(str(path), 1)
    assert uncached.layout() == changed.layout()
    probes._temporary = original_temporary
    code = 'import sys;sys.path.insert(0,sys.argv[1]);import supercov_probes as p;print(p.load_plan(sys.argv[2],1)[1].digest)'
    children = [subprocess.Popen([sys.executable, '-c', code, sys.argv[1], str(path)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) for _ in range(4)]
    for process in children:
        out, err = process.communicate()
        assert process.returncode == 0 and out.strip() == changed.digest, (out,err)
    assert probes.load_plan(str(path), 1)[1].layout() == changed.layout()
`));

test('runtime descriptors are close-on-exec; a reused descriptor is not the original launch file', { skip: skip || process.platform === 'win32' }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary); plan = root / 'plan.json'
    plan.write_text(json.dumps({'version':1,'root':str(root),'files':{'a.py':file_plan('a')}}))
    sentinel = root / 'launch'; sentinel.write_text('launch')
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='fd', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'), SUPERCOV_CONTEXT=json.dumps({'test':'t','phase':'call'}))
    inspect = '''import os, supercov_runtime as rt
expected = os.stat('launch')
for fd in range(4, 64):
    try: actual = os.fstat(fd)
    except OSError: continue
    assert (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino), fd
    assert not os.get_inheritable(fd), fd
runtime = rt.runtime()
assert runtime.current_identity()['test'] == 't'
assert all(not os.get_inheritable(slot.descriptor) for slot in runtime.live_slots)
'''
    launch = 'import os, sys; keeper=os.open(os.devnull,os.O_RDONLY); os.dup2(keeper,3,inheritable=True); os.set_inheritable(3,True); fd=os.open("launch",os.O_RDONLY); os.dup2(fd,9,inheritable=False); os.execve(sys.executable,[sys.executable,"-c",' + repr(inspect) + '], ' + repr(env) + ')'
    child(launch, root, plain)
`));

test('stdlib-only children preserve stdout, stderr and exit status', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary); plan = root / 'plan.json'
    plan.write_text(json.dumps({'version':1,'root':str(root),'files':{'a.py':file_plan('a')}}))
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='streams', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    for code in ['pass', 'print("ready")', 'import sys;sys.stderr.write("expected stderr\\\\n");sys.exit(3)']:
        baseline = subprocess.run([sys.executable,'-c',code], env=plain, cwd=root, capture_output=True)
        measured = subprocess.run([sys.executable,'-c',code], env=env, cwd=root, capture_output=True)
        assert (measured.returncode, measured.stdout, measured.stderr) == (baseline.returncode, baseline.stdout, baseline.stderr), (code, measured.stderr)
    child('''import os,sys,subprocess,supercov_runtime
supercov_runtime.runtime().switch({'test':'isolated-env','phase':'call'})
environment = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
code = 'import os; assert not any(k.startswith("SUPERCOV_") for k in os.environ)'
result = subprocess.run([sys.executable,'-c',code], env=environment, capture_output=True)
assert result.returncode == 0, result.stderr
assert result.stdout == result.stderr == b''
''', root, env)
`));

test('imports and dynamic compile preserve caller future flags on cold and warm caches', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary)
    annotated = 'def f(value: int) -> bool: return True\\n'
    # Exercise planned imports, explicit loaders, and planned/unplanned compile.
    for name in ['ordinary', 'explicit', 'dynamic']:
        (root / (name + '.py')).write_text(annotated)
    (root / 'future.py').write_text('from __future__ import annotations\\n' + annotated)
    driver = r'''import __future__, ast, json, pathlib
import ordinary, future
from importlib.machinery import SourceFileLoader
explicit = {}; exec(SourceFileLoader('explicit', 'explicit.py').get_code('explicit'), explicit)
values = [ordinary.f.__annotations__, future.f.__annotations__, explicit['f'].__annotations__]
source = pathlib.Path('dynamic.py').read_text()
for filename in ['<dynamic>', str(pathlib.Path('dynamic.py').resolve())]:
    for prefix in ['', 'from __future__ import annotations\\n']:
        for flags, dont_inherit in [(0, False), (0, True), (__future__.annotations.compiler_flag, True)]:
            caller = prefix + 'code = compile(source, filename, "exec", flags, dont_inherit)'
            ns = dict(source=source, filename=filename, flags=flags, dont_inherit=dont_inherit)
            exec(compile(caller, '<caller>', 'exec', dont_inherit=True), ns)
            result = {}; exec(ns['code'], result)
            values.append(result['f'].__annotations__)
    # AST inputs and compile's eval mode must retain normal behavior too.
    result = {}; exec(compile(ast.parse(source), filename, 'exec'), result)
    values.append(result['f'].__annotations__)
assert eval(compile('1 + 2', '<eval>', 'eval')) == 3
# A second future flag catches implementations that only handle annotations.
ns = {}; exec(compile('from __future__ import barry_as_FLUFL\\nresult = eval(compile("1 <> 2", "<eval>", "eval"))', '<barry>', 'exec'), ns)
assert ns['result'] is True
print(json.dumps(values, default=repr, sort_keys=True))
'''
    # Escape sequences above are part of the child program, not this launcher.
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    plan = root / 'plan.json'
    plan.write_text(json.dumps({'version':1,'root':str(root),'files':{name + '.py':{} for name in ['ordinary','future','explicit','dynamic']}}))
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='annotations', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    expected = child(driver, root, plain)
    for _ in range(2): assert child(driver, root, env) == expected
`));

test('compiled caches replay per-obligation limitations and recover from malformed entries', { skip }, () => run(fixture + `
if sys.version_info < (3,11): sys.exit(0)
source = 'try:\\n    raise ExceptionGroup("g", [ValueError()])\\nexcept* ValueError:\\n    pass\\nexcept* TypeError:\\n    pass\\n'
plan = {'tries': [{'body': [[2,4],[2,46]], 'handlers': [{'selected':h+':selected','missed':h+':missed','bare':False} for h in ['value','type']], 'success':'try:success','raised':'try:raised'}]}
fp = probes.FileProbes('sample.py', plan, probes.SLOT_HEADER); fp._finish()
with tempfile.TemporaryDirectory() as cache:
    reports = []
    def compile_once():
        reports.clear()
        probing = probes.Probing({}, lambda path: None, cache)
        probing.report = lambda *item: reports.append(item)
        return probing.compile(source, 'sample.py', fp)
    cold = compile_once(); expected = list(reports)
    assert [item[3] for item in expected] == ['value', 'type'], expected
    # Verify an actual cache hit, not an accidental successful recompilation.
    original = probes.instrument
    probes.instrument = lambda *args: (_ for _ in ()).throw(AssertionError('warm cache transformed source'))
    warm = compile_once()
    assert cold.co_code == warm.co_code and reports == expected
    probes.instrument = original
    import marshal
    for invalid in [b'truncated', marshal.dumps((None, [])), marshal.dumps((cold, [('bad',)]))]:
        for path in pathlib.Path(cache).glob('*.pyc'): path.write_bytes(invalid)
        compile_once()
        assert reports == expected
`));

test('a compiled cache entry is used only for the exact source it was compiled from', { skip }, () => run(fixture + `
# One file, one numbering, one interpreter: the cache entry is found by those,
# so an edited source lands on the same entry and must never get its code.
fp = probes.FileProbes('edited.py', {}, probes.SLOT_HEADER); fp._finish()
with tempfile.TemporaryDirectory() as cache:
    def compiled(text):
        namespace = {}
        exec(probes.Probing({}, lambda path: None, cache).compile(text, 'edited.py', fp), namespace)
        return namespace['VALUE']
    first, second = 'VALUE = 1\\n', 'VALUE = 2\\n'
    assert compiled(first) == 1
    assert compiled(second) == 2, 'an edited source reused the cached code'
    original = probes.instrument
    probes.instrument = lambda *args: (_ for _ in ()).throw(AssertionError('warm cache transformed source'))
    assert compiled(second) == 2, 'the edit is cached in turn'
    probes.instrument = original
    assert compiled(first) == 1
    assert compiled(first.encode()) == 1, 'bytes and text sources are told apart'
`));

test('shared compiled caches respect child interpreter optimization levels', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary)
    (root / 'optimized.py').write_text('"module doc"\\nflag = __debug__\\ndef f():\\n    assert False\\n    return 1\\n')
    plan = root / 'plan.json'
    plan.write_text(json.dumps({'version':1,'root':str(root),'files':{'optimized.py':{}}}))
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='optimization', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    driver = '''import json, optimized
try: result = optimized.f()
except AssertionError: result = 'assertion'
print(json.dumps([optimized.flag, optimized.__doc__, result]))
'''
    for options in [[], ['-O'], ['-OO'], [], ['-OO'], ['-O']]:
        command = [sys.executable, *options, '-c', driver]
        baseline = subprocess.run(command, cwd=root, env=plain, capture_output=True)
        measured = subprocess.run(command, cwd=root, env=env, capture_output=True)
        assert baseline.returncode == measured.returncode == 0, (baseline.stderr, measured.stderr)
        assert (measured.stdout, measured.stderr) == (baseline.stdout, baseline.stderr), (options, baseline.stdout, measured.stdout)
`));

test('compiled cache preserves source encoding and traceback filenames', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as cache:
    probing = probes.Probing({}, lambda path: None, cache)
    sites = probes.SiteProbes('sample.py', [])
    source = '# coding: latin-1\\nvalue = "é"\\ndef f(): return value\\n'
    # The bytes have the same digest input as UTF-8-encoded str, but their
    # encoding cookie changes what Python evaluates. Relative and absolute
    # loader paths must also retain their respective traceback filenames.
    for value in [source, source.encode('utf-8'), source]:
        for filename in ['sample.py', str(pathlib.Path(cache) / 'sample.py'), 'sample.py']:
            expected = probes._original_compile(value, filename, 'exec', dont_inherit=True)
            actual = probing.compile(value, filename, sites)
            plain = {}; measured = {}; exec(expected, plain); exec(actual, measured)
            assert measured['value'] == plain['value']
            assert actual.co_filename == expected.co_filename
            assert measured['f'].__code__.co_filename == plain['f'].__code__.co_filename
`));

test('optional adapters load on demand and retain context for early and late imports', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary); plan = root / 'plan.json'
    plan.write_text(json.dumps({'version':1,'root':str(root),'files':{'a.py':file_plan('a')}}))
    (root / 'adapter_worker.py').write_text('def inspect_context(queue):\\n    import supercov_runtime\\n    queue.put(supercov_runtime.runtime().current_identity())\\n')
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    measured = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='adapters', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    child('''import sys
assert 'subprocess' not in sys.modules
assert 'multiprocessing.process' not in sys.modules
assert 'concurrent.futures.thread' not in sys.modules
assert 'unittest' not in sys.modules
''', root, measured)
    driver = '''import json, os, sys
import supercov_runtime
runtime = supercov_runtime.runtime() or supercov_runtime.install()
runtime.switch({'test':'inherited','phase':'call'})
import concurrent.futures, subprocess, multiprocessing, unittest
from adapter_worker import inspect_context
with concurrent.futures.ThreadPoolExecutor(1) as pool:
    assert pool.submit(runtime.current_identity).result()['test'] == 'inherited'
code = 'import json,supercov_runtime;print(json.dumps(supercov_runtime.runtime().current_identity()))'
result = subprocess.run([sys.executable,'-c',code],capture_output=True,text=True)
assert result.returncode == 0 and result.stderr == '', result.stderr
assert json.loads(result.stdout)['test'] == 'inherited'
context = multiprocessing.get_context('spawn')
queue = context.Queue(); worker = context.Process(target=inspect_context, args=(queue,))
worker.start()
assert queue.get(timeout=20)['test'] == 'inherited'
worker.join(timeout=20)
assert worker.exitcode == 0, worker.exitcode
queue.close(); queue.join_thread()
class Example(unittest.TestCase):
    def test_case(self): self.assertTrue(True)
result = unittest.TestResult()
Example('test_case').run(result)
assert result.wasSuccessful() and result.testsRun == 1
assert any(identity['test'].endswith('Example.test_case') for identity in runtime.identities.values())
'''
    child(driver, root, measured)
    # Libraries present before installation must be patched immediately too.
    before = dict(plain, PYTHONPATH=sys.argv[1])
    configure = 'import concurrent.futures, concurrent.futures.thread, subprocess, multiprocessing, unittest, os\\nos.environ.update(' + repr({k:v for k,v in measured.items() if k.startswith('SUPERCOV_')}) + ')\\n'
    child(configure + driver, root, before)
`));


test('condition probes preserve truth side effects, short circuiting and errors', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary)
    (root / 'compound.py').write_text(source)
    (root / 'single.py').write_text(source.replace('a and b', 'a'))
    single = file_plan('single')
    single['decisions'][0]['span'] = [[2,7],[2,8]]
    single['decisions'][0]['conditions'] = single['decisions'][0]['conditions'][:1]
    plan = root / 'plan.json'
    plan.write_text(json.dumps({'version':1,'root':str(root),'files':{'compound.py':file_plan('compound'),'single.py':single}}))
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='truth', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    code = '''import compound, single
calls = []
class Truth:
    def __init__(self, name, value): self.name, self.value = name, value
    def __bool__(self): calls.append(self.name); return self.value
class Length:
    def __init__(self, name, value): self.name, self.value = name, value
    def __len__(self): calls.append(self.name); return int(self.value)
class Raising:
    def __bool__(self): calls.append('raise'); raise ValueError('truth failed')
for choose in (compound.choose, single.choose):
    for kind in (Truth, Length):
        for a,b in ((False,False),(False,True),(True,False),(True,True)):
            calls.clear()
            result = choose(kind('a',a),kind('b',b))
            expected = a and b if choose is compound.choose else a
            assert result == ('yes' if expected else 'no')
            assert calls == (['a','b'] if choose is compound.choose and a else ['a']), calls
    calls.clear()
    try: choose(Raising(), True)
    except ValueError as error: assert str(error) == 'truth failed'
    else: raise AssertionError('truth exception was swallowed')
    assert calls == ['raise']
    calls.clear()
    try: choose(Truth('invalid', 1), True)
    except TypeError: pass
    else: raise AssertionError('invalid __bool__ return was accepted')
    assert calls == ['invalid']
'''
    child(code, root, plain)
    child(code, root, env)
`));

// cloudpickle sends a function that another process cannot import as its code
// and the globals that names: attrs' own tests sent a closure of a measured
// module, and found a ContextVar among them.
test('a probe is pickled as the one of the process that loads it, or as its sink', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary)
    # One that names vars calls a probe for each condition.
    (root / 'm.py').write_text(source.replace('return "no"', 'return "no" or vars'))
    plan = root / 'plan.json'
    plan.write_text(json.dumps({'version': 1, 'root': str(root), 'files': {'m.py': file_plan('m')}}))
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='pickled', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    child('''import contextvars, marshal, pathlib, pickle, types
import m, supercov_probes
named = {name: getattr(supercov_probes, name) for name in supercov_probes.PROBE_NAMES}
for name, probe in named.items():
    again = pickle.loads(pickle.dumps(probe))
    assert again == probe, name
    if isinstance(probe, types.MethodType):
        # As cloudpickle has a method: the function and what it is bound to.
        assert types.MethodType(probe.__func__, pickle.loads(pickle.dumps(probe.__self__))) == probe
other = contextvars.ContextVar('other')
for protocol in range(2, pickle.HIGHEST_PROTOCOL + 1):
    assert pickle.loads(pickle.dumps(named['hits_get'], protocol)) == named['hits_get']
    try: pickle.dumps(other, protocol)
    except TypeError as error: refused = str(error)
    else: raise AssertionError('a ContextVar was pickled')
assert 'ContextVar' in refused, refused
space = {name: m.__dict__[name] for name in m.choose.__code__.co_names if name in m.__dict__}
assert len(space) > 1, space
pathlib.Path('sent').write_bytes(pickle.dumps((marshal.dumps(m.choose.__code__), space, named)))
''', root, env)
    # Without Supercov each probe is a sink that keeps the program's own value.
    child('''import marshal, pathlib, pickle, sys, types
code, space, named = pickle.loads(pathlib.Path('sent').read_bytes())
choose = types.FunctionType(marshal.loads(code), space)
assert [choose(a, b) for a, b in [(0, 1), (1, 0), (1, 1)]] == ['no', 'no', 'yes']
named['hits_get']()[3] = 1
assert named['condition_probe'](0, 0, 'x', True) is True
assert named['condition_value_probe'](0, 0, 'x', True) == 'x'
assert named['mutant_arith'](0, 'add', None, 2, 3) == 5
assert list(named['iter_probe'](0, 1, [1, 2])) == [1, 2]
assert not [name for name in sys.modules if name.startswith('supercov')]
''', root, plain)
    # And in a process that measures, that process's own.
    child('''import marshal, pathlib, pickle, types
import supercov_probes
code, space, named = pickle.loads(pathlib.Path('sent').read_bytes())
assert all(probe == getattr(supercov_probes, name) for name, probe in named.items())
assert types.FunctionType(marshal.loads(code), space)(1, 1) == 'yes'
''', root, env)
`));

test('value decisions keep identity, truth calls and errors for flat and nested operands', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary)
    files = {}
    for name, expr, prefix in [
        ('flat_or', 'a or b or c', 'a or b'),
        ('flat_and', 'a and b and c', 'a and b'),
        ('mixed', '(a and b) or c', 'a and b'),
        ('nested', '(a or b) or c', 'a or b'),
        ('negated', 'not (a and b)', 'not (a and b)'),
        ('inverted', 'not a or b or c', 'not a or b'),
    ]:
        line = '    return ' + expr
        (root / (name + '.py')).write_text('def choose(a, b, c):\\n' + line + '\\n')
        def span(s):
            start = line.index(s)
            return [[2, start], [2, start + len(s)]]
        plan = {'decisions': [{'id': name, 'span': span(prefix), 'value': True,
                 'outcomeTrue': name + ':t', 'outcomeFalse': name + ':f',
                 'conditions': [{'span': span('a'), 'not': int(name == 'inverted')}, {'span': span('b'), 'not': 0}]}]}
        if prefix != expr:
            plan['logical'] = [{'boolop': span(expr), 'operand': 1,
                                'shortCircuit': name + ':s', 'evaluated': name + ':e'}]
        files[name + '.py'] = plan
    path = root / 'plan.json'
    path.write_text(json.dumps({'version':1, 'root':str(root), 'files':files}))
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(path), SUPERCOV_RUN_ID='values', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    code = '''import flat_or, flat_and, mixed, nested, negated, inverted
class Truth:
    def __init__(self, label, value): self.label, self.value = label, value
    def __bool__(self):
        calls.append(self.label)
        if self.value is None: raise ValueError(self.label)
        self.value = not self.value
        return not self.value
class ByLength:
    __init__ = Truth.__init__
    __len__ = Truth.__bool__
for module in (flat_or, flat_and, mixed, nested, negated, inverted):
    for kind in (Truth, ByLength):
        for a in (False, True, None):
            for b in (False, True, None):
                values = (kind("a", a), kind("b", b), kind("c", None))
                calls = []
                try:
                    value = module.choose(*values)
                    result = value if type(value) is bool else next(v.label for v in values if v is value)
                except ValueError as exc:
                    result = "raised " + str(exc)
                print(module.__name__, kind.__name__, a, b, calls, result)
'''
    expected = child(code, root, plain)
    observed = child(code, root, env)
    assert observed == expected, (observed, expected)
    # A cached copy compiled with probes must behave the same without them.
    child('''import pathlib, marshal
for file in pathlib.Path('.').glob('*.py'):
    file.with_suffix('.pycdata').write_bytes(marshal.dumps(compile(file.read_text(), str(file.resolve()), 'exec')))
''', root, env)
    loader = '''import pathlib, marshal, sys, types
for file in pathlib.Path('.').glob('*.pycdata'):
    module = sys.modules[file.stem] = types.ModuleType(file.stem)
    exec(marshal.loads(file.read_bytes()), vars(module))
'''
    assert child(loader + code, root, plain) == expected
`));

test('a value decision returns its operand in every planned file, not only the first', { skip }, () => run(fixture + `
with tempfile.TemporaryDirectory() as temporary:
    root = pathlib.Path(temporary)
    (root / 'first.py').write_text(source)
    (root / 'pick.py').write_text('def pick(a, b, c):\\n    return a or b or c\\n')
    # The prefix supplies the decision vector. The last operand has
    # separate hits for short-circuiting and evaluation.
    pick = {"decisions": [{"id": "pick:d", "kind": "value", "value": True, "span": [[2,11],[2,17]],
                           "outcomeTrue": "pick:t", "outcomeFalse": "pick:f",
                           "conditions": [{"span": [[2,11],[2,12]], "not": 0}, {"span": [[2,16],[2,17]], "not": 0}]}],
            "logical": [{"boolop": [[2,11],[2,22]], "operand": 1, "shortCircuit": "pick:s", "evaluated": "pick:e"}]}
    plan = root / 'plan.json'
    plan.write_text(json.dumps({'version':1,'root':str(root),'files':{'first.py':file_plan('first'),'pick.py':pick}}))
    plain = {k:v for k,v in os.environ.items() if not k.startswith('SUPERCOV_') and k != 'PYTHONPATH'}
    env = dict(plain, PYTHONPATH=sys.argv[1], SUPERCOV_PYTHON_PLAN=str(plan), SUPERCOV_RUN_ID='value', SUPERCOV_PYTHON_EVIDENCE_DIR=str(root / 'evidence'))
    code = \'\'\'import first, pick
assert pick.pick(None, '/b', 'c') == '/b', pick.pick(None, '/b', 'c')
assert pick.pick('/a', None, 'c') == '/a'
assert pick.pick(None, '', 'c') == 'c'
assert pick.pick(0, None, None) is None
\'\'\'
    child(code, root, plain)
    child(code + '''import supercov_runtime, supercov_probes
rt = supercov_runtime.runtime()
hits = rt.hits_var.get()
start = rt.regions[1]
# a=true, a=false/b=true, a=false/b=false. Ternary digits encode
# skipped/false/true, then one low bit for the decision outcome.
assert {i for i in range(18) if hits[start + i]} == {5, 15, 8}
assert {rt.index.ids[i] for i in range(len(rt.index.ids)) if hits[supercov_probes.SLOT_HEADER + i]} >= {"pick:s", "pick:e"}
''', root, env)
`));

test('a match without a catch-all preserves selected, missed and unmatched outcomes', { skip }, () => run(fixture + `
if sys.version_info < (3, 10): raise SystemExit(0)
import ast
source = 'def choose(value, allow=True):\\n    match value:\\n        case 1:\\n            return "one"\\n        case 2 if allow:\\n            return "two"\\n    return "other"\\n'
index = probes.index_plan({'root': '.', 'files': {'m.py': {'matches': [{
    'span': [[2,4],[6,24]],
    'cases': [{'selected':'one','missed':'not-one','irrefutable':False},
              {'selected':'two','missed':'not-two','irrefutable':False}],
    'noCase': {'matched':'matched','unmatched':'unmatched'},
}]}}})
file = index.files['m.py']
tree = probes.instrument(ast.parse(source), file)
namespace = {}
hits = bytearray(index.slot_bytes)
probes.hits_get = lambda: hits
# What the runtime does as it installs: probed code reads its probes there.
import builtins
builtins.__supercov_probes__ = probes
exec(compile(tree, 'm.py', 'exec'), namespace)
for value, allow, expected, observed in [
    (1, True, 'one', {'one','matched'}),
    (2, True, 'two', {'not-one','two','matched'}),
    (2, False, 'other', {'not-one','not-two','unmatched'}),
    (3, True, 'other', {'not-one','not-two','unmatched'}),
]:
    hits[:] = bytes(len(hits))
    assert namespace['choose'](value, allow) == expected
    actual = {name for i,name in enumerate(index.ids) if hits[probes.SLOT_HEADER+i]}
    assert actual == observed, (value, allow, actual, observed)
`));

test('an operator tells how far it went, and what runs next stands for what led to it', { skip }, () => run(fixture + `
import ast, builtins, types
import supercov_runtime as rt
source = '''def pick(a, b, c):
    while True:
        try:
            value = a() or b() or c()
            if value is None:
                return value
            return pick(lambda: 0, b, c) or value
        finally:
            done = 1
'''
def logical(operand, line, start, end):
    name = f"{line}:{operand}"
    return {"id": name, "evaluated": name + ":evaluated", "shortCircuit": name + ":short", "operand": operand,
            "boolop": [[line, start], [line, end]], "decision": None}
plan = {"statements": [{"id": "s2", "start": [2, 4], "into": "s3"}, {"id": "s3", "start": [3, 8], "into": "s4"}]
                      + [{"id": f"s{n}", "start": [n, column]} for n, column in [(4, 12), (5, 12), (6, 16), (7, 12), (9, 12)]],
        "functions": [{"id": "f", "name": "pick", "span": [[1, 0], [9, 20]], "first": "s2"}],
        "decisions": [{"id": "d", "span": [[5, 15], [5, 28]], "outcomeTrue": "d:t", "outcomeFalse": "d:f",
                       "whenTrue": "s6", "whenFalse": "s7", "conditions": [{"span": [[5, 15], [5, 28]], "not": 0}]}],
        "logical": [logical(1, 4, 20, 37), logical(2, 4, 20, 37), logical(1, 7, 19, 49)]}
index = probes.index_plan({"files": {"m.py": plan}})
names = {probes.SLOT_HEADER + n: name for n, name in enumerate(index.ids)}
region = index.regions[0]
names.update({region: "false", region + 1: "true"})
stores = []
class Slot:
    def __setitem__(self, k, value): stores.append(names[k])
    # A list no hit is in yet, for each function that asks.
    @property
    def seen(self): return dict.fromkeys(names), object(), self
slot = Slot()
stub = types.SimpleNamespace(hits_var=types.SimpleNamespace(get=lambda: slot))
builtins.__supercov_probes__ = types.SimpleNamespace(**{name: None for name in probes.PROBE_NAMES})
builtins.__supercov_probes__.__dict__.update(
    hits_get=lambda: slot,
    operand_probe=lambda value: rt.Runtime._operand_probe(stub, value),
    boolop_probe=lambda operands, value: rt.Runtime._boolop_probe(stub, operands, value))
tree = probes.instrument(ast.parse(source), index.files["m.py"])
space = {}; exec(compile(tree, "m.py", "exec"), space)
def ran(*operands):
    del stores[:]
    try: given = space["pick"](*operands)
    except ZeroDivisionError: given = "raised"
    return given, list(stores)
nothing, end = lambda: None, ["s9"]
# One store each: s4 stands for the function, the loop and the try, and s6 and
# s7 for the test.
assert ran(nothing, nothing, nothing) == (None, ["s4", "4:1:evaluated", "4:2:evaluated", "s5", "s6", "s9"]), stores
implied = dict(index.implied)
number = {name: k for k, name in names.items()}
assert sorted(names[k] for k in implied[number["s4"]]) == ["f", "s2", "s3"], implied
assert [names[k] for k in implied[number["s6"]]] == ["true"] and [names[k] for k in implied[number["s7"]]] == ["false"]
# One that raises finished nothing.
assert ran(nothing, lambda: 1 / 0, nothing) == ("raised", ["s4", "s9"]), stores
# An operand that comes back to its own operator, and the operand itself.
kept = []
given, seen = ran(nothing, nothing, iter([kept, None]).__next__)
assert given is kept
given, seen = ran(lambda: 1, nothing, nothing)
assert given == 1
assert seen == ["s4", "4:1:short", "4:2:short", "s5", "s7", "s4", "4:1:evaluated", "4:2:evaluated", "s5", "s6", "s9", "7:1:evaluated", "s9"], seen
`));

test('a text without the names looked for answers for its tree', { skip }, () => run(fixture + `
import ast
import supercov_instrument as instrumenter
def names(source):
    text = source.encode('utf-8')
    return instrumenter._identifiers(ast.parse(source), text), instrumenter._identifiers(ast.parse(source), None)
for source, expected in [
    ('value = 1\\n', set()),
    ('directory = evaluate(variables)\\n', set()),
    ('_scv_s = 1\\n', {'_scv_s'}),
    ('def f():\\n    return locals()\\n', {'locals'}),
    ('from m import _scv_h2 as h\\n', {'_scv_h2'}),
    ('def f():\\n    global _scv_h\\n', {'_scv_h'}),
    # Letters Python reads as these: only the tree tells.
    ('_\\u017fcv_s = \\uff44ir()\\n', {'_scv_s', 'dir'}),
]:
    assert names(source) == (expected, expected), (source, names(source))
# A comment that has one costs a walk and changes nothing.
assert names('x = 1  # eval\\n') == (set(), set())
alias = lambda source: instrumenter.choose_alias(ast.parse(source), 's', source.encode('utf-8'))
assert alias('exec("x")\\n') == '_scv_s'
assert alias('_scv_s = 1\\n') == '_scv_s1'
assert alias('_\\u017fcv_s = 1\\n') == '_scv_s1'
# pytest hands over a test file's tree: its text is read where there is one.
with tempfile.TemporaryDirectory() as temporary:
    path = pathlib.Path(temporary) / 'test_a.py'
    path.write_text('_scv_s = 1\\nassert _scv_s\\n')
    assert probes._text_of(str(path)) == path.read_bytes()
    assert probes._text_of(str(path) + '.none') is None
`))

test('a condition on another line still records names and constants, down to its exact span', { skip }, () => run(fixture + `
import ast
from supercov_instrument import _Inserter
tree = ast.parse("""
def choose(a):
    return (
        1 if a and
        True else 0,
        a if a else None,
    )
""")
decision, single = tree.body[0].body[0].value.elts
def span(n):
    return n.lineno, n.col_offset, n.end_lineno, n.end_col_offset

plan = probes.FileProbes("file.py", {}, 0)
plan.leaves = {span(n): (7, i, False) for i, n in enumerate(decision.test.values)}
plan.decisions = {span(decision.test): 7}
plan.singles = {span(single.test): 12}
seen = []
def condition(d, i, value, inverted):
    seen.append((d, i, value, inverted))
    return value
def record(d, value):
    seen.append((d, value))
    return value
names = dict(probes.PROBE_NAMES, condition_probe='condition', decision_probe='record', single_probe='record')
_Inserter(plan, names, False).visit(tree)
exec(compile(tree, 'file.py', 'exec'))
assert choose(False) == (0, None)
assert seen == [(7, 0, False, False), (7, False), (12, False)], seen
seen.clear()
assert choose(True) == (1, True)
assert seen == [(7, 0, True, False), (7, 1, True, False), (7, True), (12, True)], seen
`));

test('checking for local inspection includes nested bodies, defaults and decorators', { skip }, () => run(fixture + `
import ast
from supercov_instrument import _uses_locals
for source, expected in [
    ("def outer():\\n    def inner(): return locals()", True),
    ("def f(a=vars()): pass", True),
    ("@wrap(dir())\\ndef f(): pass", True),
    ("async def f(): return [eval(s) for s in items]", True),
    ("def f(): return (lambda: exec(s))", True),
    ("def f(): return obj.locals('dir', 'eval')", False),
]:
    assert _uses_locals(ast.parse(source).body[0]) is expected, source
`));

test('a comprehension reads the iterator when Python does and marks only its first step', { skip }, () => run(fixture + `
import ast, asyncio, types
from supercov_instrument import _Inserter
from supercov_runtime import Runtime
source = """
def stream(it):
    return (x for x in it)
def collect(it):
    return [x for x in it]
def nested(it):
    return [x for sub in [it] for x in sub]
def astream(it):
    return (x async for x in it)
async def acollect(it):
    return [x async for x in it]
"""
tree = ast.parse(source)
plan = probes.FileProbes("file.py", {}, 0)
plan.loops = {(n.lineno, n.col_offset, n.end_lineno, n.end_col_offset): (1, 2)
              for n in ast.walk(tree) if isinstance(n, ast.Name) and n.id in ("it", "sub")}
_Inserter(plan, probes.PROBE_NAMES, False).visit(tree)
rt = Runtime.__new__(Runtime)
rt.hits_var = types.SimpleNamespace(get=lambda: slot)
measured = {probes.PROBE_NAMES[p]: getattr(rt, "_" + p) for p in ("iter_probe", "aiter_probe")}
plain = {}
exec(source, plain)
exec(compile(tree, "file.py", "exec"), measured)
class Source:
    def __init__(self): self.events = []; self.values = iter([1, 2])
    def __iter__(self): self.events.append("iter"); return self
    def __next__(self): self.events.append("next"); return next(self.values)
    def __aiter__(self): self.events.append("aiter"); return self
    async def __anext__(self):
        self.events.append("anext")
        try: return next(self.values)
        except StopIteration: raise StopAsyncIteration
async def inspect(program, name):
    s = Source()
    result = program[name](s)
    initial = list(s.events)
    if name == "astream": result = [x async for x in result]
    if name == "acollect": result = await result
    return initial, list(result), s.events
for name in ("stream", "collect", "nested", "astream", "acollect"):
    slot = {}
    actual = asyncio.run(inspect(measured, name))
    expected = asyncio.run(inspect(plain, name))
    assert actual == expected, (name, actual, expected)
    assert slot == {1: 1}, (name, slot)
for values in ([3], [], iter([4]), iter([])):
    slot = {}
    stream = measured["stream"](values)
    assert slot == {}
    creator = slot
    slot = {}
    assert slot == ({1: 1} if list(stream) else {2: 1})
    assert creator == {}
class Broken:
    def __iter__(self): return self
    def __next__(self): raise ValueError("late")
slot = {}
stream = measured["stream"](Broken())
try: next(stream)
except ValueError as error: assert str(error) == "late"
else: raise AssertionError("iteration failure was lost")
assert slot == {}
`));

test('a generator records each hit for the test that resumed it, including throw and close', { skip }, () => run(fixture + `
import ast
from supercov_instrument import _Inserter

class Slot(dict):
    @property
    def seen(self):
        return seen, self.mark, self

def fresh():
    slot = Slot()
    slot.mark = object()
    return slot

def hits():
    return slot

def instrument(source):
    tree = ast.parse(source)
    plan = probes.FileProbes("file.py", {}, 0)
    plan.statements = {(n.lineno, n.col_offset): n.lineno for n in ast.walk(tree) if isinstance(n, ast.stmt)}
    _Inserter(plan, {"hits_get": "hits", "value_probe": "value"}, False).visit(tree)
    return tree

seen = [None] * 100
slot = fresh()
source = """def stream():
    try:
        for i in [3, 4, 5]:
            x = i
            y = x + 1
            yield y
            yield from [x]
            z = y
    except ValueError:
        handled = True
    finally:
        closed = True
"""
tree = instrument(source)
assert 'hits().seen' in ast.unparse(tree)
exec(compile(tree, 'file.py', 'exec'))
for action in ('throw', 'close', 'next'):
    stream_in_use = stream()
    slot = fresh()
    assert next(stream_in_use) == 4 and set(slot) == {2, 3, 4, 5, 6}
    assert not any(v is slot for v in stream_in_use.gi_frame.f_locals.values())
    slot = fresh()
    assert next(stream_in_use) == 3 and set(slot) == {7}
    slot = fresh()
    if action == 'next':
        assert next(stream_in_use) == 5 and set(slot) == {8, 4, 5, 6}
        stream_in_use.close()
    if action == 'throw':
        try:
            stream_in_use.throw(ValueError)
        except StopIteration:
            pass
        assert set(slot) == {10, 12}
    if action == 'close':
        stream_in_use.close()
        assert set(slot) == {12}

# The caller itself can loop. Even the probes before and after the
# inner loop need only one store apiece for each test's mark.
class Counting(Slot):
    def __setitem__(self, k, v):
        assert k not in self
        super().__setitem__(k, v)

tree = instrument("""def called():
    start = 1
    for i in [3, 4]:
        x = i
        y = x + 1
    return y
""")
exec(compile(tree, 'file.py', 'exec'))
for _ in range(2):
    slot = Counting()
    slot.mark = object()
    assert called() == called() == 5
    assert set(slot) == {2, 3, 4, 5, 6}

# A single store in the loop can also repeat across calls. An empty
# first call must not claim the body or suppress a later arrival.
tree = instrument("""def total(items):
    result = 0
    for i in items:
        result += i
    return result
""")
exec(compile(tree, 'file.py', 'exec'))
for _ in range(2):
    slot = Counting()
    slot.mark = object()
    assert total([]) == 0 and set(slot) == {2, 3, 5}
    assert total([2, 3]) == 5 and set(slot) == {2, 3, 4, 5}

# A yield inside a larger expression cannot be wrapped on its own.
for expression in ['result = yield y', 'yield (yield y)']:
    tree = instrument(source.replace('yield y', expression))
    assert 'hits().seen' not in ast.unparse(tree)
    compile(tree, 'file.py', 'exec')
`));
