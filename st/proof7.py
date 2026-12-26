"""tscproof.py <project> <today's supercov> <new supercov> <out dir> <tsc.js…> -- <options JSON lines file>
For each tsc and option set: what tsc prints, its exit code and its outputs, plain, under today's Supercov and under the new one.
A set is a list of arguments (outputs in <out>), or {"args": […], "tree": true} for outputs wherever the project has them."""
import glob, json, os, re, shutil, subprocess, sys
project, today, new, out = sys.argv[1:5]; rest = sys.argv[5:]; split = rest.index('--')
compilers, sets = rest[:split], [json.loads(l) for l in open(rest[split + 1]) if l.strip()]
project = os.path.realpath(project); out = os.path.realpath(out)
tracked = set(subprocess.run(['git', 'ls-files'], cwd=project, stdout=subprocess.PIPE, text=True).stdout.splitlines())
def tree(root, keep=lambda p: True):
    found = {}
    for base, dirs, names in os.walk(root):
        dirs[:] = [d for d in dirs if d not in ('.git', '.supercov', 'node_modules')]
        for n in names:
            p = os.path.join(base, n); r = os.path.relpath(p, root)
            if keep(r) and not os.path.islink(p): found[r] = open(p, 'rb').read()
    return found
built = lambda r: r not in tracked and re.search(r'\.([cm]?jsx?(\.map)?|d\.[cm]?ts(\.map)?|tsbuildinfo)$', r)
def run(command, given, whole):
    place = os.path.join(out, 'o')
    if os.path.isdir(place): shutil.rmtree(place)
    for old in glob.glob(os.path.join(project, '.supercov/workspaces/workspace/*')): shutil.rmtree(old, ignore_errors=True)
    for left in tree(project, built): os.remove(os.path.join(project, left))
    for notes in glob.glob(os.path.join(project, 'node_modules/.tmp/*')) + glob.glob(os.path.join(out, '*.tsbuildinfo')): os.remove(notes)
    done = subprocess.run(command + [a.replace('<out>', place) for a in given], cwd=project, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=dict(os.environ, NO_COLOR='1', SUPERCOV_KEEP_WORKSPACE='1'))
    said = [l for l in done.stdout.splitlines() if l.strip() and not re.match(r'^\[(supercov|coverage)\]|^supercov: |^run ', l)]
    said = [re.sub(r'/\.supercov/workspaces/workspace/[^/]+', '', l) for l in said]
    said = [re.sub(r'\d+:\d+:\d+( [AP]M)? - ', '', l) for l in said if not (l.startswith('TSFILE: ') and l.endswith('/info'))]
    files = tree(place)
    if whole:
        copies = glob.glob(os.path.join(project, '.supercov/workspaces/workspace/*'))
        at = project if len(command) == 2 else copies[0]
        files = tree(at, built)
        if len(command) == 2:
            for r in files: os.remove(os.path.join(project, r))
    # The notes of a build are the copy's under the new one.
    files = {k: v for k, v in files.items() if not k.endswith('.tsbuildinfo') and k != 'info'}
    return done.returncode, said, files, done.stdout
bad = 0
for compiler in compilers:
    for each in sets:
        given, whole = (each['args'], True) if isinstance(each, dict) else (each, False)
        p, t, n = run(['node', compiler], given, whole), run([today, '--', 'node', compiler], given, whole), run([new, '--', 'node', compiler], given, whole)
        code = lambda tree: {k: v for k, v in tree.items() if re.search(r'\.[cm]?jsx?(\.map)?$', k)}
        types = lambda tree: {k: v for k, v in tree.items() if re.search(r'\.d\.[cm]?ts$', k)}
        problems = []
        if (p[0], p[1]) != (n[0], n[1]): problems.append(f'said: plain {p[0]} {[l for l in p[1] if l not in n[1]][:4]} | new {n[0]} {[l for l in n[1] if l not in p[1]][:4]}')
        if sorted(p[2]) != sorted(n[2]): problems.append(f'files: plain {sorted(set(p[2]) - set(n[2]))[:5]} | new {sorted(set(n[2]) - set(p[2]))[:5]}')
        wrong = [k for k in code(n[2]) if code(t[2]).get(k) != code(n[2])[k]]
        if wrong: problems.append(f'code of {len(wrong)}: ' + ', '.join(wrong[:8]))
        wrong = [k for k in types(p[2]) if types(p[2]).get(k) != types(n[2]).get(k)]
        if wrong: problems.append(f'declarations of {len(wrong)}: ' + ', '.join(wrong[:8]))
        lost = [k for k in types(p[2]) if types(p[2]).get(k) != types(t[2]).get(k)]
        version = compiler.split('/node_modules/')[0].split('/')[-1]
        print('SAME' if not problems else 'DIFFERENT', version, ' '.join(given), f'| exit {p[0]} (today {t[0]}), {len(code(n[2]))} files of code, {sum(k in code(p[2]) and code(p[2])[k] != v for k, v in code(n[2]).items())} of them copies, {len(types(n[2]))} declarations ({len(lost)} wrong today), {sum("error TS" in l for l in p[1])} errors (today {sum("error TS" in l for l in t[1])})', flush=True)
        for q in problems: print('     ', q[:900]); bad += 1
sys.exit(1 if bad else 0)
