"""ruby.py <project> <supercov> <out> -- <test command>: plain and measured, whole and sampled."""
import glob, os, statistics, subprocess, sys, time
root, supercov, out = sys.argv[1], os.path.abspath(sys.argv[2]), os.path.abspath(sys.argv[3])
command = sys.argv[5:]
os.makedirs(out, exist_ok=True)
here = os.path.dirname(os.path.abspath(__file__))
gems = subprocess.run(['gem', 'env', 'gemdir'], capture_output=True, text=True).stdout.strip()
def run(prefix=(), env=None):
    began = time.time()
    done = subprocess.run([*prefix, *command], cwd=root, capture_output=True, text=True, env={**os.environ, 'SUPERCOV_PHASE_TIMING': '1', **(env or {})})
    return time.time() - began, done
for _ in range(3): took, done = run((supercov,))
print(done.stdout[-700:]); print(done.stderr[-900:])
plain, measured = [], []
for _ in range(12):
    plain.append(run()[0]); took, done = run((supercov,)); measured.append(took)
print('plain', round(statistics.median(plain), 3), 'supercov', round(statistics.median(measured), 3)); print([l for l in done.stderr.splitlines() if 'timings' in l])
work = glob.glob(os.path.join(root, '.supercov/runs/*/evidence.raw.gz'))
print('archive', max(os.path.getsize(p) for p in work))
for name, prefix in (('plain', ()), ('supercov', (supercov,))):
    for mode in ('cpu', 'wall'):
        run(prefix, {'PROF_OUT': os.path.join(out, f'{name}-{mode}'), 'PROF_GEMS': gems, 'PROF_MODE': mode, 'RUBYOPT': f'-r{here}/prof.rb'})
for path in sorted(glob.glob(os.path.join(out, '*-*.*'))):
    print('\n=====', os.path.basename(path)); print(open(path).read())
print(run((supercov,), {'SUPERCOV_RUBY_DEBUG': '1'})[1].stderr[-3000:])
