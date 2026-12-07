"""Per commit after the pin: the functions whose translated code changed against the commit's first
parent, and the test-seconds that reach each (the every-test capture, calls-all.jsonl).

  python3 changed-fns.py <supergateway clone> <calls-all.jsonl> <out.jsonl>

A function's fingerprint is the translator's (`fid_hashes`: its generated Lean, normalised, its
nested closures' fingerprints included), named through the deep IR's function table. A module whose
start-up changed (`init_shape_hash`) or that does not translate counts as changed for every test that
reaches any of its functions. One JSON line per commit: the changed functions with their old and new
source and the tests reaching them; `selected_s`, the Node seconds of the tests that reach any change
(function-level selection).
"""
import collections, glob, json, os, re, subprocess, sys, tempfile

here = os.path.dirname(os.path.abspath(__file__))
root = os.path.dirname(os.path.dirname(here))
TL = os.path.join(root, 'target', 'release', 'supercov-lean')
PIN = os.environ.get('SUPERGATEWAY_SHA', '0e25afeeefe4000b2ef99a1b7aa38675464091f4')
repo, calls_f, out_f = sys.argv[1:4]
work = tempfile.mkdtemp()


def git(*a):
    return subprocess.run(['git', '-C', repo, *a], capture_output=True, text=True, check=True).stdout


cache = {}


def fingerprints(rev):
    """{file: (init hash, {name: (hash, line, lines)})}, and the source of each file."""
    if rev in cache:
        return cache[rev]
    d = os.path.join(work, rev[:12])
    os.makedirs(d)
    subprocess.run(f'git -C "{repo}" archive {rev} src | tar -x -C "{d}"', shell=True, check=True)
    files = sorted(os.path.relpath(p, d) for p in glob.glob(os.path.join(d, 'src', '**', '*.ts'), recursive=True))
    o = os.path.join(d, 'out')
    q = subprocess.run([TL, 'translate', '--link', '--out', o, '--root', d, *files], cwd=d, capture_output=True, text=True)
    spans, mods, parse_err = {}, {}, set()
    for line in q.stdout.splitlines():
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if 'fid_hashes' in r:
            mods[r['module']] = (r['init_shape_hash'], r['fid_hashes'])
        elif 'fn' in r:
            # keyed by line: the report names a method `Class.m`, the IR's table `Class#m`
            spans[(r['file'], r['line'])] = max(r['lines'], spans.get((r['file'], r['line']), 0))
        elif 'parse_error' in r:
            parse_err.add(r['file'])
    out, src = {}, {}
    for f in files:
        src[f] = open(os.path.join(d, f)).read()
        if f not in mods:
            out[f] = (('untranslated', f in parse_err), {})
            continue
        init, fids = mods[f]
        name = 'M_' + ''.join(c if c.isalnum() else '_' for c in f[:-3])
        t = subprocess.run([TL, 'ir', '--lean', 'X', os.path.join(o, 'Generated', name + '.lean')], capture_output=True, text=True).stdout
        k = t.find('functions := #[')
        table = []
        if k >= 0:
            body = t[k + len('functions := #['):t.index(']', k)]
            table = re.findall(r'\("((?:[^"\\]|\\.)*)", (\d+), (\d+)\)', body)
        fns = {}
        seen = collections.Counter()
        for n, line, fid in table:
            seen[n] += 1
            key = n if seen[n] == 1 else f'{n}@{seen[n]}'
            fid = int(fid)
            fns[key] = (fids[fid] if fid < len(fids) else '', int(line), spans.get((f, int(line)), 1))
        out[f] = (init, fns)
    cache[rev] = (out, src)
    return cache[rev]


def text(src, line, lines):
    return '\n'.join(src.splitlines()[line - 1:line - 1 + lines])


# reach: per (file, fn) the tests that call it; per file the tests that call into it
tests = {}
reach = collections.defaultdict(set)
reach_file = collections.defaultdict(set)
for l in open(calls_f):
    r = json.loads(l)
    if 'tested' in r:
        tests[(r['tested'], r['test'])] = (r.get('ms') or 0) / 1000
        continue
    k = (r['file_test'], r['test'])
    reach[(r['file'], r['fn'])].add(k)
    reach_file[r['file']].add(k)

commits = git('rev-list', '--reverse', '--topo-order', f'{PIN}..origin/main').split()
with open(out_f, 'w') as out:
    for c in commits:
        parent = git('rev-parse', f'{c}^1').strip()
        (old, osrc), (new, nsrc) = fingerprints(parent), fingerprints(c)
        changes = []
        for f in sorted(set(old) | set(new)):
            oi, ofn = old.get(f, (None, {}))
            ni, nfn = new.get(f, (None, {}))
            if oi == ni and set(ofn) == set(nfn) and all(ofn[k][0] == nfn[k][0] for k in ofn):
                continue
            if oi != ni:
                changes.append({'file': f, 'fn': None, 'kind': 'module start-up' if oi and ni else ('added module' if ni else 'removed module'),
                                'tests': sorted(reach_file.get(f, ()))})
            for n in sorted(set(ofn) | set(nfn)):
                a, b = ofn.get(n), nfn.get(n)
                if a and b and a[0] == b[0]:
                    continue
                base = n.split('@')[0]
                changes.append({'file': f, 'fn': n, 'kind': 'changed' if a and b else ('added' if b else 'removed'),
                                'old': text(osrc.get(f, ''), a[1], a[2]) if a else None,
                                'new': text(nsrc.get(f, ''), b[1], b[2]) if b else None,
                                'tests': sorted(reach.get((f, base), ()))})
        sel = set()
        for ch in changes:
            sel |= set(map(tuple, ch['tests']))
            ch['tests_s'] = round(sum(tests.get(tuple(t), 0) for t in ch['tests']), 3)
        rec = {'commit': c, 'parent': parent, 'changes': changes, 'selected': len(sel),
               'selected_s': round(sum(tests.get(t, 0) for t in sel), 3),
               'selected_tests': sorted(sel)}
        out.write(json.dumps(rec) + '\n')
        out.flush()
        print(c[:10], len(changes), 'changes', len(sel), 'tests', rec['selected_s'], 's', flush=True)
