"""rounds.py <rounds> <name=dir=TSN=command>…: wall and processor seconds of each command, in turn, in changing order"""
import os, resource, statistics, subprocess, sys, time
rounds = int(sys.argv[1]); runs = [a.split('=', 3) for a in sys.argv[2:]]
took = {r[0]: [] for r in runs}; cpu = {r[0]: [] for r in runs}
for n in range(-1, rounds):
    order = runs if n % 2 else runs[::-1]
    for name, directory, tsn, command in order:
        env = dict(os.environ, TSN=tsn)
        before = resource.getrusage(resource.RUSAGE_CHILDREN); start = time.monotonic()
        done = subprocess.run(command, shell=True, cwd=directory, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        wall = time.monotonic() - start; after = resource.getrusage(resource.RUSAGE_CHILDREN)
        passing = [l.strip() for l in done.stdout.splitlines() if 'passing' in l or 'failing' in l or l.strip().startswith('Tests:')]
        timings = [l.strip() for l in done.stdout.splitlines() if 'timings initialization' in l or 'tsc timings' in l]
        print(n, name, round(wall, 2), 'exit', done.returncode, passing, *(t[:220] for t in timings), flush=True)
        if done.returncode: print(done.stdout[-3000:])
        if n >= 0:
            took[name].append(wall); cpu[name].append(after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime)
for name in took: print(f'{name:28s} {statistics.median(took[name]):7.2f} s  processor {statistics.median(cpu[name]):7.2f} s   {[round(t, 2) for t in took[name]]}')
