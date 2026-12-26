"""real.py <project dir> <rounds> <command> <name=binary>…: a real project's own test command, plain and under each Supercov:
how each ended, what its tests counted, what it left in the project, and the time it took."""
import os, re, subprocess, sys, time
where, rounds, command = sys.argv[1], int(sys.argv[2]), sys.argv[3]
how = [('plain', '')] + [tuple(a.split('=', 1)) for a in sys.argv[4:]]
def git(*args): return subprocess.run(['git', '-C', where, *args], capture_output=True, text=True).stdout
plain = left = None
times = {name: [] for name, _ in how}
for n in range(rounds):
    for name, binary in (how if n % 2 == 0 else how[:1] + how[:0:-1]):
        git('checkout', '-q', '.'); git('clean', '-qfd')
        start = time.monotonic()
        done = subprocess.run((f'{binary} -- ' if binary else '') + command, shell=True, cwd=where, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        wall = time.monotonic() - start; times[name].append(wall)
        out = re.sub(r'\x1b\[[0-9;]*m', '', done.stdout)
        counts = [l.strip() for l in out.splitlines() if re.match(r'\s*(# (tests|pass|fail) \d|\d+ (passing|failing|pending)|Tests: )', l) or re.match(r'\s*.? ?(tests|pass|fail) \d+$', l)]
        errors = sorted(set(re.findall(r'\S+\(\d+,\d+\): error TS\d+|\S+:\d+:\d+ - error TS\d+|\S+: TS\d+', out)))
        status = git('status', '--short').splitlines()
        result = (done.returncode, counts, errors)
        print(n, name, f'{wall:.2f} s', 'exit', done.returncode, counts[:6], f'{len(errors)} type errors', errors[:4], f'{len(status)} files left', status[:6], flush=True)
        if name == 'plain': plain, left = result, status
        elif result != plain or status != left:
            print(f'   DIFFERENT from plain: ' + ('result ' if result != plain else '') + ('left ' if status != left else ''))
        if done.returncode and n == 0: print('\n'.join('      ' + l[:300] for l in out.splitlines()[-45:]))
for name in times: print(f'{name:10s}', ' '.join(f'{t:.2f}' for t in sorted(times[name])))
