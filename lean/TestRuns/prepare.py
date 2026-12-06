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
    'node:fs': 'node/fs.mjs',
    'node:string_decoder': 'node/string_decoder.mjs',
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

# `t.mock.module(...)`: a bare specifier, or a project file named by URL. A mocked file stays
# unlinked: its importers import `mock-file:<path>`, which the test runner's registry answers.
MOCK_BARE = re.compile(r'''mock\.module\(\s*['"]([^'"]+)['"]''')
MOCK_URL = re.compile(r'''new URL\(\s*['"]([^'"]+)['"]\s*,\s*import\.meta\.url\s*\)\.href''')


def closure(skip):
    seen, todo = set(), [test]
    while todo:
        f = todo.pop()
        if f in seen or f in skip:
            continue
        seen.add(f)
        src = open(os.path.join(root, f)).read()
        for m in IMPORT.finditer(src):
            spec = next(g for g in m.groups() if g)
            if spec.startswith('.'):
                r = resolve(f, spec)
                if r:
                    todo.append(r)
    return seen


seen = closure(set())
mocked_bare, mocked_files = set(), set()
for f in seen:
    src = open(os.path.join(root, f)).read()
    for m in MOCK_BARE.finditer(src):
        mocked_bare.add(m.group(1)[5:] if m.group(1).startswith('node:') else m.group(1))
    for m in re.finditer(r'mock\.module\(\s*' + MOCK_URL.pattern, src):
        r = resolve(f, m.group(1))
        if r:
            mocked_files.add(r)
seen = closure(mocked_files)


def rewrite(f, src):
    def url(m):
        r = resolve(f, m.group(1))
        return f"'mock-file:{r}'" if r in mocked_files else m.group(0)

    def imp(m):
        spec = next(g for g in m.groups() if g)
        if spec.startswith('.') and resolve(f, spec) in mocked_files:
            return m.group(0).replace(spec, 'mock-file:' + resolve(f, spec))
        return m.group(0)

    return IMPORT.sub(imp, MOCK_URL.sub(url, src))


files = []
for f in sorted(seen):
    dst = os.path.join(work, f)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    src = open(os.path.join(root, f)).read()
    open(dst, 'w').write(rewrite(f, src) if mocked_files else src)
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
    if spec[5:] in mocked_bare:
        continue
    if '__shims/' + rel in shim_files:
        args += ['--alias', f'{spec}=__shims/{rel}']
print('\n'.join(args))
