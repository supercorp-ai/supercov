"""Repair the theorems one supergateway commit broke where the commit's own tests accept the new
behaviour, and record what each repair cost.

  python3 repair.py <supergateway clone> <commit> <history.json (history.sh)> <out.jsonl>

A theorem here is `outcome "<file>" <i> = "pass"`: the pinned test run over the translated
program, decided by the kernel. When a commit changes behaviour on purpose, the pinned test's
expectations are out of date, so the repair is a new statement: the test with its expectations
updated, accepted when the model run passes and the kernel decides it.

Two routes per broken theorem, both checked the same way (gen.sh, sg-screen, kernel.sh):
- mechanical: the commit's own version of the test file, no model;
- model: a hosted Claude model (REPAIR_MODEL, default claude-opus-5-5) gets the pinned test file,
  the failure, and the commit's src/ diff (not the commit's tests), and returns the updated
  file; up to REPAIR_ATTEMPTS attempts, each failure fed back.
Per theorem: attempts, input/output/cache tokens, dollars, wall minutes, lines changed, route.
Needs ANTHROPIC_API_KEY for the model route; without it only the mechanical route runs.
"""
import difflib, json, os, re, shutil, subprocess, sys, tempfile, time

here = os.path.dirname(os.path.abspath(__file__))
lean = os.path.dirname(here)
repo, commit, hist_f, out_f = sys.argv[1:5]
MODEL = os.environ.get('REPAIR_MODEL', 'claude-opus-5-5')
ATTEMPTS = int(os.environ.get('REPAIR_ATTEMPTS', '3'))
# $ per million tokens: input, output, cache write (5 min), cache read
PRICES = {'claude-opus-5-5': (4.0, 20.0, 5.0, 0.20), 'claude-sonnet-5-5': (2.0, 10.0, 2.5, 0.10),
          'claude-fable-5-2': (8.0, 40.0, 10.0, 0.20), 'claude-opus-4-8': (5.0, 25.0, 6.25, 0.50)}

hist = json.load(open(hist_f))
# REPAIR_ALL_BROKEN=1 (synthetic changes, no own tests): every broken theorem, the change taken as intended
todo = [t for t in hist['tests'] if t['state'] == 'broken' and (t.get('node_own') is True or os.environ.get('REPAIR_ALL_BROKEN'))]
if not todo:
    sys.exit(0)

def sh(cmd, **kw):
    return subprocess.run(cmd, shell=True, capture_output=True, text=True, **kw)

def git(*a):
    return subprocess.run(['git', '-C', repo, *a], capture_output=True, text=True, check=True).stdout

pinned = os.environ.get('SUPERGATEWAY_SHA', '0e25afeeefe4000b2ef99a1b7aa38675464091f4')
work = tempfile.mkdtemp()
stage = os.path.join(work, 'c')
os.makedirs(stage)
# REPAIR_SRC_DIR + REPAIR_DIFF: a revision that is not a commit (a synthetic change), its src/ and diff
if os.environ.get('REPAIR_SRC_DIR'):
    shutil.copytree(os.path.join(os.environ['REPAIR_SRC_DIR'], 'src'), os.path.join(stage, 'src'))
    shutil.copy(os.path.join(os.environ['REPAIR_SRC_DIR'], 'package.json'), stage)
    src_diff = open(os.environ['REPAIR_DIFF']).read()
else:
    subprocess.run(f"git -C '{repo}' archive {commit} src package.json | tar -x -C '{stage}'", shell=True, check=True)
    src_diff = git('diff', f'{commit}^', commit, '--', 'src')
os.symlink(os.path.join(repo, 'node_modules'), os.path.join(stage, 'node_modules'))

def tests_dir(file, text):
    """A tests tree with the pinned helpers and `file` replaced by `text`."""
    d = tempfile.mkdtemp(dir=work)
    subprocess.run(f"git -C '{repo}' archive {pinned} tests | tar -x -C '{d}'", shell=True, check=True)
    with open(os.path.join(d, file), 'w') as f:
        f.write(text)
    return d

def check(file, test, n, text):
    """Is `test` (its n-th occurrence) in `file` = text a theorem at the commit? (ok, why)"""
    d = tests_dir(file, text)
    g = sh(f"SG_TESTS_FROM='{d}' '{here}/gen.sh' '{stage}' '{file}'")
    if g.returncode:
        return False, 'translation failed: ' + g.stderr[-1500:]
    b = sh('lake build sg-screen SgTheorems.KTime', cwd=lean)
    if b.returncode:
        return False, 'build failed: ' + (b.stdout + b.stderr)[-1500:]
    s = sh(f".lake/build/bin/sg-screen '{file}'", cwd=lean, timeout=1800)
    rows = [json.loads(l) for l in s.stdout.splitlines() if l.strip()]
    mine = [r for r in rows if r.get('test') == test]
    if len(mine) <= n:
        whole = [r for r in rows if 'test' not in r]
        return False, f'test "{test}" not found' + (f" (file: {whole[0]['outcome']})" if whole else '')
    r = mine[n]
    if r.get('outcome') != 'pass':
        why = f"the model run of the test: {r.get('outcome')}"
        if (r.get('outcome') or '').startswith('fail'):
            why += node_failure(d, file, test)
        return False, why
    kin, kout = os.path.join(work, 'k.jsonl'), os.path.join(work, 'kout.jsonl')
    with open(kin, 'w') as f:
        f.write(json.dumps(r) + '\n')
    sh(f"'{here}/kernel.sh' '{kin}' '{kout}' {os.environ.get('SG_KERNEL_LIMIT', '600')} 1", cwd=lean)
    k = [json.loads(l) for l in open(kout) if l.strip()] if os.path.exists(kout) else []
    if not k or k[0].get('kernel') != 'true':
        return False, f"the run passes, but the kernel: {k[0].get('kernel') if k else 'no answer'}"
    return True, f"kernel {k[0].get('ms', 0):.0f} ms"

def node_failure(d, file, test):
    """What Node says when it runs `test` of the candidate tests tree `d` against the commit: the
    model's own message is only "assertion failed", Node's has the actual and expected values."""
    run = tempfile.mkdtemp(dir=work)
    for x in ('src', 'package.json', 'node_modules'):
        os.symlink(os.path.join(stage, x), os.path.join(run, x))
    if os.path.exists(os.path.join(repo, 'tsconfig.json')):
        os.symlink(os.path.join(repo, 'tsconfig.json'), os.path.join(run, 'tsconfig.json'))
    # a copy: Node resolves a symlinked file's imports from its real path
    shutil.copytree(os.path.join(d, 'tests'), os.path.join(run, 'tests'))
    pat = '^' + re.escape(test) + '$'
    p = sh(f"node --import tsx --test --experimental-test-module-mocks --test-reporter=spec "
           f"--test-name-pattern={json.dumps(pat)} '{file}'", cwd=run, timeout=300)
    out = p.stdout + p.stderr
    lines = [l for l in out.splitlines() if l.strip()]
    i = next((k for k, l in enumerate(lines) if 'Error' in l or 'error:' in l or 'expected' in l.lower()), None)
    if i is None:
        return ''
    return '\nNode, running that test file against the change:\n' + '\n'.join(lines[i:i + 25])[:2500]

def changed(a, b):
    return sum(1 for l in difflib.unified_diff(a.splitlines(), b.splitlines(), lineterm='', n=0)
               if l[:1] in '+-' and not l.startswith(('+++', '---')))

SYSTEM = """You maintain theorems over a TypeScript project's tests. Each theorem states that one \
test passes when the project's code is translated to Lean and run; the Lean kernel decides it. A \
commit changed the code on purpose, the project's maintainers accept the new behaviour, and one \
theorem no longer holds because its test's expectations describe the old behaviour.

Update that one test's expectations so it describes the new behaviour. Rules:
- change only the named test; keep its name and every other test as it is;
- keep it a real check: assert the new behaviour precisely, never delete or weaken assertions to \
make it pass;
- reply with the complete updated test file in a single ```ts block and nothing after it."""

def model_repair(t, pinned_text, why0):
    import anthropic
    client = anthropic.Anthropic()
    msgs = [{'role': 'user', 'content': [
        {'type': 'text', 'text': f"Change {commit[:12]}: its diff of src/\n\n```diff\n{src_diff}\n```",
         'cache_control': {'type': 'ephemeral'}},
        {'type': 'text', 'text': f"Test file {t['file']} (pinned version):\n\n```ts\n{pinned_text}\n```\n\n"
         f"The theorem for the test \"{t['test']}\" fails at this commit: {why0}\n\n"
         f"Update that test."}]}]
    rec = {'model': MODEL, 'attempts': 0, 'input_tokens': 0, 'output_tokens': 0,
           'cache_write_tokens': 0, 'cache_read_tokens': 0, 'ok': False, 'tries': []}
    for _ in range(ATTEMPTS):
        rec['attempts'] += 1
        with client.beta.messages.stream(
                model=MODEL, max_tokens=64000, system=SYSTEM, messages=msgs,
                thinking={'type': 'adaptive'}, output_config={'effort': 'high'},
                betas=['server-side-fallback-2026-07-01'], extra_body={'fallbacks': 'default'}) as st:
            resp = st.get_final_message()
        u = resp.usage
        rec['input_tokens'] += u.input_tokens
        rec['output_tokens'] += u.output_tokens
        rec['cache_write_tokens'] += u.cache_creation_input_tokens or 0
        rec['cache_read_tokens'] += u.cache_read_input_tokens or 0
        rec['served_by'] = resp.model
        if resp.stop_reason == 'refusal':
            rec['tries'].append({'why': 'refusal'})
            break
        text = ''.join(b.text for b in resp.content if b.type == 'text')
        m = re.findall(r'```(?:ts|typescript)\n(.*?)```', text, re.S)
        if not m:
            why = 'no ```ts block in the reply'
            ok = False
        else:
            cand = m[-1]
            ok, why = check(t['file'], t['test'], t.get('n', 0), cand)
            rec['lines_changed'] = changed(pinned_text, cand)
        rec['tries'].append({'ok': ok, 'why': why[:500]})
        if ok:
            rec['ok'] = True
            break
        msgs += [{'role': 'assistant', 'content': resp.content},
                 {'role': 'user', 'content': f"That file is not accepted: {why}\nFix it and reply with the complete file again."}]
    p = PRICES.get(MODEL, PRICES['claude-opus-5-5'])
    rec['dollars'] = round((rec['input_tokens'] * p[0] + rec['output_tokens'] * p[1] +
                            rec['cache_write_tokens'] * p[2] + rec['cache_read_tokens'] * p[3]) / 1e6, 4)
    return rec

with open(out_f, 'a') as out:
    for t in todo:
        pinned_text = git('show', f"{pinned}:{t['file']}")
        r = {'commit': commit, 'file': t['file'], 'i': t['i'], 'test': t['test'], 'broken': t.get('outcome')}
        # mechanical: the commit's own test file
        t0 = time.time()
        try:
            if os.environ.get('REPAIR_SRC_DIR'): raise subprocess.CalledProcessError(1, 'no commit')
            own = git('show', f"{commit}:{t['file']}")
            ok, why = check(t['file'], t['test'], t.get('n', 0), own)
            r['mechanical'] = {'ok': ok, 'why': why[:500], 'lines_changed': changed(pinned_text, own),
                               'minutes': round((time.time() - t0) / 60, 2)}
        except subprocess.CalledProcessError:
            r['mechanical'] = {'ok': False, 'why': 'no own test file (no commit, or the commit has none)'}
        if os.environ.get('ANTHROPIC_API_KEY'):
            t0 = time.time()
            r['repair'] = model_repair(t, pinned_text, t.get('outcome') or 'the run does not pass')
            r['repair']['minutes'] = round((time.time() - t0) / 60, 2)
        out.write(json.dumps(r) + '\n')
        out.flush()
        print(json.dumps({k: r[k] for k in ('file', 'i')} | {'mechanical': r['mechanical'].get('ok'),
              'model': (r.get('repair') or {}).get('ok'), 'attempts': (r.get('repair') or {}).get('attempts'),
              'dollars': (r.get('repair') or {}).get('dollars')}))
shutil.rmtree(work, ignore_errors=True)
