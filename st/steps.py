# Run by `supercov -- python3 steps.py <rounds> <out dir> <plain dir> <env0> <test> <native> <variants dir>` in the copy: what a
# test process costs, by what its file does (stepfiles.py): the processor time of each step under Supercov, over plain.
import base64, sys
source = open(__file__.replace('steps.py', 'probe.py')).read()
exec(source[:source.index('\nfiles = sorted(')])
files = sorted(glob.glob('tests/zz-*.test.js')); programs = sorted(glob.glob('tests/fixtures/zz-p*.js')); cases = ['plain', 'native', *names]
scope = dict(version=1, runId=os.environ['SUPERCOV_RUN_ID'], workerId='node:test-1-abc', testId='node:test:0123456789abcdef01234567', testKey='k', retry=0, attemptId='a-1')
carried = base64.urlsafe_b64encode(json.dumps(dict(version=1, scope=scope)).encode()).decode().rstrip('=')
def environment(case, program):
    cwd, env = of(case); env = dict(env)
    if program:
        env.pop('NODE_TEST_CONTEXT', None)
        if case not in ('plain', 'native'): env['SUPERCOV_CONTEXT'] = carried
    return cwd, env
def one(cwd, env, cmd):
    a = resource.getrusage(resource.RUSAGE_CHILDREN); t = time.perf_counter()
    r = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    w = time.perf_counter() - t; b = resource.getrusage(resource.RUSAGE_CHILDREN)
    if r.returncode: print('exit', r.returncode, cmd, r.stderr[-300:])
    return dict(wall=w * 1e3, user=(b.ru_utime - a.ru_utime) * 1e3, sys=(b.ru_stime - a.ru_stime) * 1e3, faults=b.ru_minflt - a.ru_minflt)
work = [(f, False) for f in files] + [(p, True) for p in programs]
real = sorted(f for f in glob.glob('tests/*.test.js') if '/zz-' not in f)
for c in cases:
    for i in range(3):
        for f, p in work + [(f, False) for f in real[:40]]: cwd, env = environment(c, p); subprocess.run(['node', f], cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True)
    empty(); shutil.rmtree('/tmp/ov/v8cov', ignore_errors=True)
got = {}
for i in range(int(rounds)):
    for c in (cases if i % 2 == 0 else cases[::-1]):
        for f, p in work: cwd, env = environment(c, p); got.setdefault((c, f), []).append(one(cwd, env, ['node', f]))
        empty(); shutil.rmtree('/tmp/ov/v8cov', ignore_errors=True)
m = lambda c, f, k: statistics.mean(sorted(x[k] for x in got[c, f])[2:-2])
cpu = lambda c, f: m(c, f, 'user') + m(c, f, 'sys')
print(f"{'processor time in ms (user + system)':<38}{'plain':>9}" + ''.join(f'{c:>9}' for c in cases[1:]) + '   over plain: processor time, and by how much that is more than the step before; then wall, faults')
before = {}
for f, p in work:
    print(f"{f.split('/')[-1]:<38}{cpu('plain', f):9.2f}" + ''.join(f'{cpu(c, f):9.2f}' for c in cases[1:]) + '   ' + '  '.join(f"{c} {cpu(c, f) - cpu('plain', f):+7.2f} ({cpu(c, f) - cpu('plain', f) - before.get(c, 0):+6.2f}) {m(c, f, 'wall') - m('plain', f, 'wall'):+7.2f} {m(c, f, 'faults') - m('plain', f, 'faults'):+6.0f}" for c in cases[1:]))
    for c in cases[1:]: before[c] = cpu(c, f) - cpu('plain', f)
kinds = open(__file__.replace('steps.py', 'kinds.py')).read(); exec(kinds)
