"""The general (function-level) theorems against code changes: synthetic mutations and history.

  python3 general-hist.py prepare <general1b.jsonl> <out general.jsonl>
  python3 general-hist.py prepare-tests <general1b.jsonl> <out general.jsonl> <theorem>…
  python3 general-hist.py revisions <supergateway clone> <out revisions.txt>
  python3 general-hist.py run <general.jsonl> <supergateway clone> <revisions.txt> <out.jsonl> [shard k/n]

prepare: one general theorem per (theorem, function) from route 1b's proved variants (lift first,
else a proved route 2 path with its conditions).
prepare-tests: every distinct call the named theorems' tests make, one general theorem each (lift
first, else a proved path), so a test is skippable at a revision when all of its hold.
revisions: the mutations (data/mutations-*.jsonl, each applied alone to the pinned src/) and the
commits after the pinned one (first-parent order of origin/main), one per line (`mut m01`, `commit <sha>`).
run: the result term of every general theorem at the pinned commit (the baseline), then per
revision of this shard: fingerprints of the translated modules (gen.sh, pinned tests); a theorem
is affected when its function's module or a module that one imports (transitively) changed; each
affected theorem is derived again by the same proof (`js_run` from start-up, under its path
conditions) and compared with the baseline term: holds (the same term: its test need not run),
differs, or not derived (stuck / timeout / error). For every affected case the theorem's test runs
in Node (pinned test file against the revision's src/): does each break coincide with a failing
test, and does any case that holds hide one. One JSON line per (revision, affected theorem), and
one per revision with its counts.
"""
import glob, json, os, re, shutil, subprocess, sys, tempfile, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from general import lean_run, mangle, shard  # noqa: E402
import general1b  # noqa: E402

here = os.path.dirname(os.path.abspath(__file__))
lean = os.path.dirname(here)
PINNED = os.environ.get('SUPERGATEWAY_SHA', '0e25afeeefe4000b2ef99a1b7aa38675464091f4')


def prepare(src_f, out_f):
    rows = [json.loads(l) for l in open(src_f) if l.strip()]
    best = {}
    for r in rows:
        if r['result'] != 'proved':
            continue
        k = (r['theorem'], r['module'], r['export'])
        if k not in best or (best[k]['route'] != 'lift' and r['route'] == 'lift'):
            best[k] = r
    keep = ['theorem', 'file_test', 'i', 'test', 'module', 'export', 'args', 'captured', 'leaf', 'kind', 'value',
            'variant', 'route', 'hyps', 'rhs']
    with open(out_f, 'w') as o:
        for k in sorted(best):
            o.write(json.dumps({x: best[k].get(x) for x in keep}) + '\n')
    print(len(best), 'general theorems over', len({k[0] for k in best}), 'theorems')


def prepare_tests(src_f, out_f, theorems):
    rows = [json.loads(l) for l in open(src_f) if l.strip()]
    best = {}
    for r in rows:
        if r['result'] != 'proved' or r['theorem'] not in theorems:
            continue
        k = (r['theorem'], r['module'], r['export'], json.dumps(r['args']))
        if k not in best or (best[k]['route'] != 'lift' and r['route'] == 'lift'):
            best[k] = r
    keep = ['theorem', 'file_test', 'i', 'test', 'module', 'export', 'args', 'captured', 'leaf', 'kind', 'value',
            'variant', 'route', 'hyps', 'rhs']
    with open(out_f, 'w') as o:
        for k in sorted(best):
            o.write(json.dumps({x: best[k].get(x) for x in keep}) + '\n')
    print(len(best), 'general theorems (one per call) over', len({k[0] for k in best}), 'tests')


def revisions(repo, out_f):
    muts = sorted(glob.glob(os.path.join(here, 'data', 'mutations-*.jsonl')))[0]
    ids = [json.loads(l)['id'] for l in open(muts) if l.strip()]
    commits = subprocess.run(['git', '-C', repo, 'rev-list', '--reverse', '--topo-order', f'{PINNED}..origin/main'],
                             capture_output=True, text=True, check=True).stdout.split()
    with open(out_f, 'w') as o:
        for i in ids:
            o.write(f'mut {i}\n')
        for c in commits:
            o.write(f'commit {c}\n')
    print(len(ids), 'mutations,', len(commits), 'commits')


def sh(cmd, **kw):
    return subprocess.run(cmd, shell=True, capture_output=True, text=True, **kw)


def stage(repo, rev, d):
    """d gets the pinned tree (tests, configs) with the revision's src/ and package.json."""
    if os.path.exists(d):
        shutil.rmtree(d)
    os.makedirs(d)
    sh(f'git -C "{repo}" archive {PINNED} | tar -x -C "{d}"', check=True)
    kind, ident = rev.split()
    if kind == 'commit':
        shutil.rmtree(os.path.join(d, 'src'))
        sh(f'git -C "{repo}" archive {ident} src | tar -x -C "{d}"', check=True)
    else:
        muts = sorted(glob.glob(os.path.join(here, 'data', 'mutations-*.jsonl')))[0]
        m = next(json.loads(l) for l in open(muts) if l.strip() and json.loads(l)['id'] == ident)
        p = os.path.join(d, m['file'])
        s = open(p).read()
        if s.count(m['old']) != 1:
            raise RuntimeError(f'{ident}: the edit does not apply once')
        open(p, 'w').write(s.replace(m['old'], m['new']))
    os.symlink(os.path.join(repo, 'node_modules'), os.path.join(d, 'node_modules'))


def closure(d, module):
    """The module and the src/ modules it imports, transitively (relative imports)."""
    seen, todo = set(), [module]
    while todo:
        m = todo.pop()
        if m in seen:
            continue
        seen.add(m)
        try:
            text = open(os.path.join(d, m)).read()
        except OSError:
            continue
        for spec in re.findall(r"""(?:from|import)\s*\(?\s*['"](\.{1,2}/[^'"]+)['"]""", text):
            p = os.path.normpath(os.path.join(os.path.dirname(m), spec))
            for cand in (p, re.sub(r'\.js$', '.ts', p), p + '.ts', os.path.join(p, 'index.ts')):
                if os.path.isfile(os.path.join(d, cand)):
                    todo.append(cand)
                    break
    return seen


def hashes(d, files, pinned_tests):
    env = dict(os.environ, SG_HASHES_ONLY='1', SG_TESTS_FROM=pinned_tests)
    q = subprocess.run([os.path.join(here, 'gen.sh'), d, *files], capture_output=True, text=True, env=env)
    out = {}
    for line in q.stdout.splitlines():
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if 'fid_hashes' in r:
            out[(r['program'], r['module'])] = (r['init_shape_hash'], sorted(r['fid_hashes']))
    return out


def derive(g, d, tag):
    """The general theorem's result term at the translated revision (SgGen built)."""
    route = 'lift' if g['route'] == 'lift' else 'path'
    src = general1b.source(g, route, g.get('hyps') or ())
    src = '\n'.join(l for l in src.splitlines() if not l.startswith('#guard'))
    src = src.replace('set_option js.closedRuns true',
                      'set_option js.closedRuns true\nset_option pp.maxSteps 1000000\nset_option pp.deepTerms true')
    res, ms, steps, why, out = lean_run(src, d, tag)
    return res, ms, general1b.rhs_of(out) if res == 'proved' else '', why


def node_test(g, d):
    pat = '^' + re.escape(g['test']) + '$'
    env = dict(os.environ, TS_NODE_TRANSPILE_ONLY='true')
    t0 = time.time()
    try:
        q = subprocess.run(['node', '--import', 'tsx', '--test', '--experimental-test-module-mocks',
                            f'--test-name-pattern={pat}', g['file_test']], cwd=d, env=env,
                           capture_output=True, text=True, timeout=300)
        out = q.stdout + q.stderr
        npass = re.search(r'(?:#|ℹ) pass (\d+)', out)
        nfail = re.search(r'(?:#|ℹ) fail (\d+)', out)
        if nfail and int(nfail.group(1)) > 0:
            res = 'fail'
        elif npass and int(npass.group(1)) > 0 and q.returncode == 0:
            res = 'pass'
        else:
            res = 'error'
    except subprocess.TimeoutExpired:
        res, out = 'timeout', ''
    return res, round((time.time() - t0) * 1000), out[-600:] if res != 'pass' else ''


def build(progs):
    q = subprocess.run(['lake', 'build', 'SgTheorems.General', *[f'SgGen.P_{mangle(p)}' for p in progs]],
                       cwd=lean, capture_output=True, text=True)
    return q.returncode == 0, q.stdout[-2000:] + q.stderr[-2000:]


def run(gen_f, repo, revs_f, out_f, spec):
    gs = [json.loads(l) for l in open(gen_f) if l.strip()]
    revs = shard([l.strip() for l in open(revs_f) if l.strip()], spec)
    files = sorted({g['file_test'] for g in gs})
    work = tempfile.mkdtemp()
    pinned_tests = os.path.join(work, 'pinned')
    os.makedirs(pinned_tests)
    sh(f'git -C "{repo}" archive {PINNED} tests | tar -x -C "{pinned_tests}"', check=True)
    d = os.path.join(work, 'rev')
    ld = os.path.join(work, 'lean')
    os.makedirs(ld)
    out = open(out_f, 'a')
    # the baseline
    t0 = time.time()
    stage(repo, f'commit {PINNED}', d)
    base_h = hashes(d, files, pinned_tests)
    sh(f'SG_TESTS_FROM="{pinned_tests}" "{here}/gen.sh" "{d}" {" ".join(files)} > /dev/null', check=True)
    ok, log = build(files)
    if not ok:
        raise RuntimeError('baseline build failed: ' + log)
    base = {}
    for n, g in enumerate(gs):
        res, ms, rhs, why = derive(g, ld, f'b{n}')
        base[n] = rhs if res == 'proved' else None
        g['closure'] = sorted(closure(d, g['module']))
        out.write(json.dumps({'baseline': g['variant'], 'theorem': g['theorem'], 'result': res, 'ms': ms,
                              'rhs': rhs[:600], 'same_as_route1b': rhs[:200] == (g.get('rhs') or '')[:200],
                              'closure': g['closure']}) + '\n')
        out.flush()
    print(f'baseline: {sum(1 for v in base.values() if v)} of {len(gs)} derived in {time.time() - t0:.0f} s', flush=True)
    for rev in revs:
        t0 = time.time()
        rec = {'revision': rev, 'affected': 0, 'holds': 0, 'differs': 0, 'not_derived': 0}
        try:
            stage(repo, rev, d)
            h = hashes(d, files, pinned_tests)
            changed = {m for (p, m), v in h.items() if base_h.get((p, m)) != v} | \
                      {m for (p, m) in base_h if (p, m) not in h}
            rec['changed_modules'] = sorted(changed)
            aff = [n for n, g in enumerate(gs) if base[n] is not None and set(g['closure']) & changed]
            rec['affected'] = len(aff)
            if aff:
                sh(f'SG_TESTS_FROM="{pinned_tests}" "{here}/gen.sh" "{d}" {" ".join(files)} > /dev/null', check=True)
                ok, log = build(sorted({gs[n]['file_test'] for n in aff}))
                for n in aff:
                    g = gs[n]
                    if ok:
                        res, ms, rhs, why = derive(g, ld, f'r{n}')
                    else:
                        res, ms, rhs, why = 'build error', 0, '', log[-400:]
                    verdict = ('holds' if rhs == base[n] else 'differs') if res == 'proved' else 'not_derived'
                    rec[verdict] += 1
                    nres, nms, nout = node_test(g, d)
                    out.write(json.dumps({'revision': rev, 'variant': g['variant'], 'theorem': g['theorem'],
                                          'export': g['export'], 'verdict': verdict, 'lean': res, 'ms': ms,
                                          'rhs': rhs[:600], 'base_rhs': base[n][:600], 'why': why[:400],
                                          'node': nres, 'node_ms': nms, 'node_out': nout}) + '\n')
                    out.flush()
        except Exception as e:  # noqa
            rec['error'] = str(e)[:400]
        rec['s'] = round(time.time() - t0, 1)
        out.write(json.dumps(rec) + '\n')
        out.flush()
        print(rev, {k: rec[k] for k in ('affected', 'holds', 'differs', 'not_derived', 's')}, rec.get('error', ''), flush=True)


def main():
    cmd = sys.argv[1]
    if cmd == 'prepare':
        prepare(sys.argv[2], sys.argv[3])
    elif cmd == 'prepare-tests':
        prepare_tests(sys.argv[2], sys.argv[3], set(sys.argv[4:]))
    elif cmd == 'revisions':
        revisions(sys.argv[2], sys.argv[3])
    else:
        run(sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6] if len(sys.argv) > 6 else '')


if __name__ == '__main__':
    main()
