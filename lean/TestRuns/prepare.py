"""Copy a test file, the project files it imports (transitively) and the platform shims into a
work directory, and print the translate arguments: the files and the `--alias` bindings."""
import os, re, shutil, sys

root, test, work, shims = sys.argv[1:5]
IMPORT = re.compile(r'''(?:import|export)\s[^'"]*?from\s*['"]([^'"]+)['"]|import\s*\(\s*['"]([^'"]+)['"]\s*\)|import\s+['"]([^'"]+)['"]''')
ALIASES = {
    'node:test': 'node/test.mjs',
    'node:assert': 'node/assert.mjs',
    'node:assert/strict': 'node/assert.mjs',
    'node:events': 'node/events.mjs',
    'node:timers/promises': 'node/timers_promises.mjs',
    'node:http': 'node/http.mjs',
    'node:net': 'node/net.mjs',
    'node:child_process': 'node/child_process.mjs',
    'node:stream': 'node/stream.mjs',
}

def resolve(frm, spec):
    base = os.path.normpath(os.path.join(os.path.dirname(frm), spec))
    cands = [base]
    for js, ts in [('.js', '.ts'), ('.js', '.tsx'), ('.mjs', '.mts')]:
        if base.endswith(js):
            cands.append(base[: -len(js)] + ts)
    cands += [base + '.ts', base + '.js', base + '.mjs', os.path.join(base, 'index.ts')]
    for c in cands:
        if os.path.isfile(os.path.join(root, c)):
            return c
    return None

seen, todo = set(), [test]
while todo:
    f = todo.pop()
    if f in seen:
        continue
    seen.add(f)
    src = open(os.path.join(root, f)).read()
    for m in IMPORT.finditer(src):
        spec = next(g for g in m.groups() if g)
        if spec.startswith('.'):
            r = resolve(f, spec)
            if r:
                todo.append(r)

files = []
for f in sorted(seen):
    dst = os.path.join(work, f)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copy(os.path.join(root, f), dst)
    files.append(f)
shim_files = []
for dirpath, _, names in os.walk(shims):
    for n in names:
        if n.endswith('.mjs'):
            rel = os.path.relpath(os.path.join(dirpath, n), shims)
            dst = os.path.join(work, '__shims', rel)
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            shutil.copy(os.path.join(dirpath, n), dst)
            shim_files.append('__shims/' + rel)
args = [os.path.join(work, f) for f in files + shim_files]
for spec, rel in ALIASES.items():
    if '__shims/' + rel in shim_files:
        args += ['--alias', f'{spec}=__shims/{rel}']
print('\n'.join(args))
