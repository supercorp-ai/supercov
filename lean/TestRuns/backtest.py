"""History backtest of the Lean test runs: supergateway's first-parent commits after the pinned one
that change src/, each as a CI run would see it, against selecting tests without Lean.

Per commit c (first parent p), on this shard's test files:
  (a) Node, the full suite at c.
  (b) Node, only the tests whose reach changed: the translated functions and module top-level code
      a test reached at p (recorded by its Lean run at p, JSLEAN_REACH) whose fingerprint differs at
      c. A test without a recorded reach (its file not run in Lean at p, new at c) is selected; a
      change to a file the run reads as data (package.json, checked-in JSON) selects every test.
  (c) Lean on the same selected tests (TEST_NAMES_FILE), with the translator's time for the changed
      modules (their IR) counted; a selected test Lean does not run falls back to Node.
  (d) Per selected test, Lean's verdict at c against Node's (a).
The safety number: tests (b) skips that fail in Node at c.

Usage (from lean/): backtest.py <supergateway clone, full history> <out.jsonl>
                    [--shard i --shards n] [--limit n] [--head origin/main]
Every shard takes every commit and the test files whose name hashes to i mod n. One line per commit.
"""
import argparse, hashlib, json, os, subprocess, sys, tempfile, time, zlib

here = os.path.dirname(os.path.abspath(__file__))
lean_dir = os.path.dirname(here)
PINNED = os.environ.get('SUPERGATEWAY_SHA', '0e25afeeefe4000b2ef99a1b7aa38675464091f4')


def git(repo, *args):
    return subprocess.run(['git', '-C', repo, *args], check=True, capture_output=True, text=True).stdout


def source_commits(repo, head):
    out = []
    for c in git(repo, 'rev-list', '--first-parent', '--reverse', f'{PINNED}..{head}').split():
        parent = git(repo, 'rev-parse', f'{c}^1').strip()
        changed = git(repo, 'diff', '--name-only', parent, c).split()
        if any(f.startswith('src/') and f.endswith('.ts') for f in changed):
            out.append((c, parent, changed))
    return out


def lines(path):
    try:
        return [json.loads(l) for l in open(path) if l.startswith('{')]
    except (FileNotFoundError, json.JSONDecodeError):
        return []


def verdicts(path):
    """Top-level test outcomes of a reporter log: name -> True (pass) / False (fail)."""
    v = {}
    for r in lines(path):
        if 'name' in r and r.get('nesting', 0) == 0 and not r.get('skip') and not r.get('todo'):
            v[r['name']] = bool(r.get('ok'))
    return v


def run_file(test, repo, env_extra):
    env = dict(os.environ, KEEP='1', **env_extra)
    t = time.time()
    p = subprocess.run(['bash', os.path.join(here, 'run.sh'), repo, test], cwd=lean_dir, env=env,
                       capture_output=True, text=True)
    wall = time.time() - t
    summary = next((json.loads(l) for l in p.stdout.split('\n') if l.startswith('{')), {})
    work = next((l.split()[-1] for l in p.stdout.split('\n') if l.startswith('work:')), None)
    return summary, work, wall


def program(work):
    """The program's modules from translate.jsonl: g -> (module, hash); module -> init hash; and
    the translator's micros per module."""
    fns, inits, micros = {}, {}, {}
    for r in lines(os.path.join(work, 'translate.jsonl')):
        if 'fid_hashes' in r:
            inits[r['module']] = r['init_shape_hash']
            for i, h in enumerate(r['fid_hashes']):
                fns[r['base'] + i] = (r['module'], h)
        elif 'init' in r and 'micros' in r:
            micros[r['file']] = r['micros']
    return fns, inits, micros


def sha(path):
    try:
        return hashlib.sha256(open(path, 'rb').read()).hexdigest()
    except OSError:
        return None


def checkout(repo, c, state):
    git(repo, 'checkout', '--quiet', '--force', c)
    git(repo, 'clean', '-fdq', '-e', 'node_modules')
    h = git(repo, 'rev-parse', f'{c}:package-lock.json').strip()
    if h != state.get('lock'):
        p = subprocess.run(['npm', 'ci', '--no-audit', '--no-fund'], cwd=repo, capture_output=True, text=True)
        if p.returncode != 0:
            raise RuntimeError('npm ci failed: ' + p.stderr[-300:])
        state['lock'] = h
    p = subprocess.run(['npm', 'run', 'build'], cwd=repo, capture_output=True, text=True)
    if p.returncode != 0:
        raise RuntimeError('build failed: ' + p.stderr[-300:])


def test_files(repo):
    return sorted(f'tests/{n}' for n in os.listdir(os.path.join(repo, 'tests')) if n.endswith('.test.ts'))


def mine_file(f, a):
    """This shard's files: by a hash of the name, so a file stays in its shard across commits."""
    return zlib.crc32(f.encode()) % a.shards == a.shard


def data_files(repo):
    """Files a run reads as data (files.py): package.json and checked-in JSON."""
    out = {'package.json', 'node_modules/yargs/locales/en.json'}
    for t in git(repo, 'ls-files', '--', '*.json').split():
        if not t.startswith('node_modules/'):
            out.add(t)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('repo')
    ap.add_argument('out')
    ap.add_argument('--shard', type=int, default=0)
    ap.add_argument('--shards', type=int, default=1)
    ap.add_argument('--limit', type=int, default=0)
    ap.add_argument('--only', default='')
    ap.add_argument('--head', default='origin/main')
    a = ap.parse_args()
    repo = os.path.abspath(a.repo)
    mine = source_commits(repo, a.head)
    if a.only:
        mine = [m for m in mine if m[0].startswith(a.only)]
    if a.limit:
        mine = mine[:a.limit]
    state = {}
    out = open(a.out, 'a')
    scratch = tempfile.mkdtemp()
    for c, parent, changed in mine:
        rec = {'commit': c, 'parent': parent, 'changed': changed, 'shard': [a.shard, a.shards]}
        try:
            lock_changed = git(repo, 'rev-parse', f'{parent}:package-lock.json') != git(repo, 'rev-parse', f'{c}:package-lock.json')
            # 1. The parent: each file in Lean with its tests' reach (and Node's verdicts there).
            checkout(repo, parent, state)
            files_p = [f for f in test_files(repo) if mine_file(f, a)]
            at_p = {}
            nm_sha = {}
            for f in files_p:
                reach_path = os.path.join(scratch, 'reach.jsonl')
                if os.path.exists(reach_path):
                    os.remove(reach_path)
                summary, work, _ = run_file(f, repo, {'JSLEAN_REACH': reach_path})
                fns, inits, _ = program(work) if work else ({}, {}, {})
                lean_v = verdicts(os.path.join(work, 'lean.jsonl')) if work else {}
                reach = {}
                for r in lines(reach_path):
                    # a test Lean did not finish has no trustworthy reach
                    if lean_v.get(r['test']) is not None:
                        reach[r['test']] = r
                at_p[f] = {'fns': fns, 'inits': inits, 'reach': reach,
                           'node': verdicts(os.path.join(work, 'node.jsonl')) if work else {},
                           'lean': lean_v}
                if lock_changed:
                    for m in inits:
                        if m.startswith('node_modules/') and m not in nm_sha:
                            nm_sha[m] = sha(os.path.join(repo, m))
                if work:
                    subprocess.run(['rm', '-r', work])
            # 2. The commit: (a) Node on every file.
            checkout(repo, c, state)
            files_c = [f for f in test_files(repo) if mine_file(f, a)]
            node_a = {}
            for f in files_c:
                summary, work, wall = run_file(f, repo, {'NODE_ONLY': '1'})
                node_a[f] = {'ms': summary.get('node_ms'), 'tests': verdicts(os.path.join(work, 'node.jsonl')) if work else {}}
                if work:
                    subprocess.run(['rm', '-r', work])
            # The changed modules: files that differ and are in some program here; node_modules
            # files whose bytes changed (a new lockfile).
            in_programs = set()
            for d in at_p.values():
                in_programs |= set(d['inits'])
            changed_modules = {m for m in changed if m in in_programs}
            changed_modules |= {m for m, h in nm_sha.items() if sha(os.path.join(repo, m)) != h}
            data_changed = sorted(set(changed) & (data_files(repo) | {'package.json'}))
            rec['changed_modules'] = sorted(changed_modules)
            rec['data_changed'] = data_changed
            # Their fingerprints at c: one translate (IR only) of a file whose program has them.
            hashes_c = {}
            ir_c = {}
            todo = set(changed_modules)
            for f in files_c:
                if not todo:
                    break
                if f not in at_p or not (set(at_p[f]['inits']) & todo):
                    continue
                tmp = os.path.join(scratch, 'ir.jsonl')
                summary, work, _ = run_file(f, repo, {'IR_ONLY': tmp})
                fns_c, inits_c, micros = program(work) if work else ({}, {}, {})
                for m in list(todo):
                    if m in inits_c:
                        hashes_c[m] = {'init': inits_c[m], 'fns': {h for (mm, h) in fns_c.values() if mm == m}}
                        ir_c[m] = micros.get(m, 0)
                        todo.discard(m)
                if work:
                    subprocess.run(['rm', '-r', work])
            rec['ir_changed_ms'] = round(sum(ir_c.values()) / 1000, 1)

            def reach_changed(f, test):
                d = at_p[f]
                r = d['reach'][test]
                for m in r['inits']:
                    if m in changed_modules and (m not in hashes_c or hashes_c[m]['init'] != d['inits'].get(m)):
                        return True
                for g in r['fns']:
                    mh = d['fns'].get(g)
                    if mh is None:
                        return True
                    m, h = mh
                    if m in changed_modules and (m not in hashes_c or h not in hashes_c[m]['fns']):
                        return True
                return False

            # 3. Selection, then (b) and (c) on the selected tests.
            per = []
            for f in files_c:
                tests_c = node_a[f]['tests']
                sel, why = [], {}
                for t in tests_c:
                    if data_changed:
                        sel.append(t); why[t] = 'data file changed'
                    elif f not in at_p or t not in at_p[f]['reach']:
                        sel.append(t); why[t] = 'no reach at parent'
                    elif reach_changed(f, t):
                        sel.append(t); why[t] = 'reach changed'
                entry = {'file': f, 'a_node_ms': node_a[f]['ms'], 'tests': [], 'selected': len(sel)}
                bc = {}
                if sel:
                    names = os.path.join(scratch, 'names.txt')
                    open(names, 'w').write('\n'.join(sel) + '\n')
                    summary, work, _ = run_file(f, repo, {'TEST_NAMES_FILE': names})
                    entry['b_node_ms'] = summary.get('node_ms')
                    entry['c_lean_ms'] = summary.get('lean_ms')
                    entry['lean_output'] = summary.get('lean_output', [])[:3]
                    bc = {'node': verdicts(os.path.join(work, 'node.jsonl')) if work else {},
                          'lean': verdicts(os.path.join(work, 'lean.jsonl')) if work else {}}
                    if work:
                        subprocess.run(['rm', '-r', work])
                for t, nok in tests_c.items():
                    entry['tests'].append({
                        'test': t, 'node_a': nok, 'selected': t in why, 'why': why.get(t),
                        'node_b': bc.get('node', {}).get(t), 'lean_c': bc.get('lean', {}).get(t),
                        'node_p': at_p.get(f, {}).get('node', {}).get(t),
                    })
                per.append(entry)
            rec['files'] = per
        except Exception as e:  # one commit's failure is reported, the rest go on
            rec['error'] = str(e)[:500]
        out.write(json.dumps(rec) + '\n')
        out.flush()
        ts = [t for f in rec.get('files', []) for t in f['tests']]
        print(c[:7], 'tests', len(ts), 'selected', sum(t['selected'] for t in ts),
              'skipped-failing', sum(1 for t in ts if not t['selected'] and t['node_a'] is False),
              rec.get('error', ''), flush=True)


if __name__ == '__main__':
    main()
