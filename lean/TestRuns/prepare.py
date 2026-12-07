"""Copy a test file, the project files it imports (transitively) and the platform shims into a
work directory, and print the translate arguments: the files and the `--alias` bindings."""
import json, os, re, shutil, sys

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
    'node:readline': 'node/readline.mjs',
    'node:os': 'node/os.mjs',
    'node:tls': 'node/tls.mjs',
    'zod': 'npm/zod.mjs',
    'zod/v4': 'npm/zod.mjs',
    'zod/v3': 'npm/zod.mjs',
    'zod/v4-mini': 'npm/zod.mjs',
    'ajv': 'npm/ajv.mjs',
    'ajv-formats': 'npm/ajv_formats.mjs',
    'uuid': 'npm/uuid.mjs',
    'express': 'npm/express.mjs',
    'cors': 'npm/cors.mjs',
    'body-parser': 'npm/body_parser.mjs',
    'raw-body': 'npm/raw_body.mjs',
    'content-type': 'npm/content_type.mjs',
    'ws': 'npm/ws.mjs',
    'lean-mcp-ajv-provider': 'npm/mcp_ajv_provider.mjs',
    '@hono/node-server': 'npm/hono_node_server.mjs',
    'cross-spawn': 'npm/cross_spawn.mjs',
}
# Node builtins answer to their bare names too.
for _spec, _rel in list(ALIASES.items()):
    if _spec.startswith('node:'):
        ALIASES.setdefault(_spec[5:], _rel)

# Directories of `module` builds (their .js files are ES modules though the package is not typed).
esm_dirs = set()


def esm_file(path):
    """Whether a package file is an ES module: .mjs, .js under a package.json of type module, or
    .js in a package's `module` build."""
    if path.endswith('.mjs'):
        return True
    if path.endswith('.js') and any(path.startswith(d + '/') for d in esm_dirs):
        return True
    if not path.endswith('.js'):
        return False
    d = os.path.dirname(os.path.join(root, path))
    while d.startswith(root):
        pj = os.path.join(d, 'package.json')
        if os.path.isfile(pj):
            try:
                return json.load(open(pj)).get('type') == 'module'
            except ValueError:
                return False
        d = os.path.dirname(d)
    return False


def condition(target):
    """The ES-module target of a package.json exports value."""
    if isinstance(target, str):
        return target
    if isinstance(target, list):
        for t in target:
            r = condition(t)
            if r:
                return r
        return None
    if isinstance(target, dict):
        for key in ('import', 'node', 'module', 'default'):
            if key in target:
                r = condition(target[key])
                if r:
                    return r
    return None


def resolve_package(frm, spec):
    """A bare specifier's ES-module file in node_modules (nearest to the importer), or None."""
    parts = spec.split('/')
    n = 2 if spec.startswith('@') else 1
    name, sub = '/'.join(parts[:n]), '/'.join(parts[n:])
    d = os.path.dirname(frm)
    while True:
        pkg = os.path.normpath(os.path.join(d, 'node_modules', name))
        if os.path.isfile(os.path.join(root, pkg, 'package.json')):
            break
        if d in ('', '.', '/'):
            return None
        d = os.path.dirname(d)
    meta = json.load(open(os.path.join(root, pkg, 'package.json')))
    key = './' + sub if sub else '.'
    target = None
    exports = meta.get('exports')
    if isinstance(exports, (str, list)) or (isinstance(exports, dict) and not any(k.startswith('.') for k in exports)):
        exports = {'.': exports}
    if isinstance(exports, dict):
        if key in exports:
            target = condition(exports[key])
        else:
            for pat, val in exports.items():
                if '*' in pat:
                    pre, post = pat.split('*', 1)
                    if key.startswith(pre) and key.endswith(post) and len(key) >= len(pre) + len(post):
                        star = key[len(pre):len(key) - len(post)]
                        t = condition(val)
                        target = t.replace('*', star) if t else None
                        break
    elif not sub:
        target = meta.get('module') or meta.get('main') or 'index.js'
    else:
        target = sub
    if not target:
        return None
    # A `module` entry is the package's ES-module build (the same API as its `main`), whatever
    # the package type says.
    module_entry = not sub and exports is None and target == meta.get('module')
    path = os.path.normpath(os.path.join(pkg, target))
    for c in [path, path + '.js', path + '.mjs', os.path.join(path, 'index.js')]:
        if os.path.isfile(os.path.join(root, c)):
            if module_entry:
                esm_dirs.add(os.path.dirname(c))
            return c if esm_file(c) else None
    return None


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


# A string naming a script of the project (`'child.mjs'`, `'dist/index.js'`, or the script of a
# command line `'node tests/helpers/peer.mjs stdio'`): what a spawned `node <script>` runs, a fresh
# instance of the program (its source `src/<name>.ts` for `dist/`).
SCRIPT = re.compile(r'''(?:['"`]|['"`](?:exec )?node )((?:\./)?[\w@][\w./@-]*\.(?:mjs|js|ts))(?=['"`\s])''')


# A script named by a template (`node tests/helpers/${peer}.mjs`): its directory and extension;
# each string literal of the file that names such a script there (`'reverse-peer'`) is one.
SCRIPT_TEMPLATE = re.compile(r'''`(?:exec )?(?:node )?((?:\./)?[\w@][\w./@-]*/)\$\{\w+\}(\.(?:mjs|js|ts))(?=[`\s])''')
LITERAL = re.compile(r'''['"]([\w.@-]+)['"]''')


def scripts(f, src):
    out = []
    if 'node_modules/' in f:
        return out
    for m in SCRIPT_TEMPLATE.finditer(src):
        d, ext = os.path.normpath(m.group(1)), m.group(2)
        for name in sorted(set(LITERAL.findall(src))):
            c = os.path.join(d, name + ext)
            if os.path.isfile(os.path.join(root, c)) and c != f and c not in out:
                out.append(c)
    for m in SCRIPT.finditer(src):
        p = os.path.normpath(m.group(1))
        cands = [p, os.path.normpath(os.path.join(os.path.dirname(f), p))]
        # A built script runs its source: `dist/<name>.js` is `src/<name>.ts` (one copy of the
        # program, the one the tests import).
        if p.startswith('dist/') and p.endswith('.js'):
            cands.insert(0, 'src/' + p[5:-3] + '.ts')
        for c in cands:
            if not c.startswith('..') and 'node_modules' not in c and os.path.isfile(os.path.join(root, c)) and c != f:
                out.append(c)
                break
    return out


# Chunks of a package bundle replaced by a shim: the MCP SDK's bundled ajv (a CommonJS copy,
# about 1 MB of Lean per package) is the ajv model. Importers import the shim's specifier.
SUBSTITUTED = [(re.compile(r'''(?<=['"])\./ajvProvider-[\w-]+\.mjs(?=['"])'''), 'lean-mcp-ajv-provider')]


def substitute(f, src):
    if '@modelcontextprotocol/' not in f:
        return src
    for pat, spec in SUBSTITUTED:
        src = pat.sub(spec, src)
    return src


def closure(skip):
    seen, todo = set(), [test]
    while todo:
        f = todo.pop()
        if f in seen or f in skip:
            continue
        seen.add(f)
        src = substitute(f, open(os.path.join(root, f)).read())
        todo.extend(c for c in scripts(f, src) if c.endswith(('.ts', '.mjs', '.js')))
        for m in IMPORT.finditer(src):
            spec = next(g for g in m.groups() if g)
            if spec.startswith('.'):
                r = resolve(f, spec)
                if r and ('node_modules/' not in r or esm_file(r)):
                    todo.append(r)
            elif bare_ok(spec):
                r = resolve_package(f, spec)
                if r:
                    packages[(f, spec)] = r
                    todo.append(r)
    return seen


packages = {}
# Packages translated with the project: the MCP SDK (and the earlier SDK a test installs under an
# alias) and the event-stream parsers its HTTP
# transports use, yargs and its ES-module helpers. Others stay untranslated imports (calls into them are outside the model):
# bundles too large to compile per test file, or CommonJS behind an ES-module face.
FOLLOWED = {'@modelcontextprotocol/sdk', 'eventsource', 'eventsource-parser', 'yargs', 'yargs-parser', 'cliui',
            'y18n', 'escalade', 'string-width', 'strip-ansi', 'wrap-ansi', 'ansi-regex', 'ansi-styles', 'emoji-regex',
            'jsonc-parser', '@modelcontextprotocol/server', '@modelcontextprotocol/client', '@modelcontextprotocol/core',
            '@modelcontextprotocol/node', 'prev-modelcontextprotocol-sdk'}


def bare_ok(spec):
    """A bare specifier followed into node_modules: not a builtin, a shim or a mocked module."""
    if spec.startswith(('node:', 'lean:', 'mock-file:', 'real:')) or spec in ALIASES:
        return False
    parts = spec.split('/')
    if '/'.join(parts[:2] if spec.startswith('@') else parts[:1]) not in FOLLOWED:
        return False
    return spec not in mocked_bare


mocked_bare, mocked_files = set(), set()
seen = closure(set())
for f in seen:
    src = open(os.path.join(root, f)).read()
    for m in MOCK_BARE.finditer(src):
        mocked_bare.add(m.group(1)[5:] if m.group(1).startswith('node:') else m.group(1))
    for m in re.finditer(r'mock\.module\(\s*' + MOCK_URL.pattern, src):
        r = resolve(f, m.group(1))
        if r:
            mocked_files.add(r)
packages.clear()


def first_mocks(src):
    """Where the test file first mocks each file."""
    first = {}
    for m in re.finditer(r'mock\.module\(\s*' + MOCK_URL.pattern, src):
        r = resolve(test, m.group(1))
        if r and r not in first:
            first[r] = m.start()
    return first


def real_import(m, first):
    """A dynamic `import()` in the test file above its mock of that file: the real module."""
    if not (m.group(2) and m.group(2).startswith('.')):
        return None
    r = resolve(test, m.group(2))
    return r if r in first and m.start() < first[r] else None


test_src = open(os.path.join(root, test)).read()
seen = closure(mocked_files - {r for m in IMPORT.finditer(test_src) if (r := real_import(m, first_mocks(test_src)))})


def rewrite(f, src):
    def url(m):
        r = resolve(f, m.group(1))
        return f"'mock-file:{r}'" if r in mocked_files else m.group(0)

    # A dynamic `import()` in the test file above its mock of that file gets the real module, as
    # in Node.
    first = first_mocks(src) if f == test else {}

    def imp(m):
        spec = next(g for g in m.groups() if g)
        if spec.startswith('.') and resolve(f, spec) in mocked_files:
            r = resolve(f, spec)
            if f == test and real_import(m, first):
                return m.group(0)
            return m.group(0).replace(spec, 'mock-file:' + r)
        return m.group(0)

    return IMPORT.sub(imp, MOCK_URL.sub(url, src))


# `node -e <script>` with a literal script: the script as a module of its own
# (`__eval__/e<hash>.mjs`), which a spawned `node -e` runs as a fresh instance of the program. The
# hash is the child_process shim's `evalKey`: h = (31 h + unit) mod 2^32 over UTF-16 code units.
EVAL = re.compile(r"""['"](?:-e|--eval)['"]\s*,\s*(?:'([^'\\\n]*)'|"([^"\\\n]*)"|`([^`\\$]*)`)""")


def eval_key(s):
    h = 0
    b = s.encode('utf-16-le')
    for i in range(0, len(b), 2):
        h = (h * 31 + int.from_bytes(b[i:i + 2], 'little')) % 4294967296
    return h


# A file that runs `node -e` with a computed script (`exec node -e '${exit}'` over a list of
# scripts): each of its string literals that holds a call and parses as a script is a candidate
# (one Node process checks them); the shim runs the one whose text the spawn names.
USES_EVAL = re.compile(r"""(?:^|['"`\s])(?:-e|--eval)(?:['"`\s]|$)""", re.M)
LITERAL = re.compile(r"""'([^'\\\n]{3,400})'|"([^"\\\n]{3,400})"|`([^`\\$]{3,400})`""")
CHECK = "const xs = JSON.parse(require('fs').readFileSync(0, 'utf8')); const vm = require('vm');" \
    "console.log(JSON.stringify(xs.filter((x) => { try { new vm.Script(x); return true } catch { return false } })))"

eval_files = {}
for f in sorted(seen):
    if 'node_modules/' in f:
        continue
    src = open(os.path.join(root, f)).read()
    for m in EVAL.finditer(src):
        code = next(g for g in m.groups() if g is not None)
        eval_files[f'__eval__/e{eval_key(code)}.mjs'] = code
    if USES_EVAL.search(src):
        cands = sorted({next(g for g in m.groups() if g is not None) for m in LITERAL.finditer(src)})
        cands = [c for c in cands if '(' in c and f'__eval__/e{eval_key(c)}.mjs' not in eval_files]
        if cands:
            import subprocess
            ok = json.loads(subprocess.run(['node', '-e', CHECK], input=json.dumps(cands), capture_output=True,
                                           text=True, check=True).stdout)
            for code in ok:
                eval_files[f'__eval__/e{eval_key(code)}.mjs'] = code

files = []
for f in sorted(seen):
    dst = os.path.join(work, f)
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    src = substitute(f, open(os.path.join(root, f)).read())
    open(dst, 'w').write(rewrite(f, src) if mocked_files else src)
    files.append(f)
for f, code in sorted(eval_files.items()):
    os.makedirs(os.path.join(work, '__eval__'), exist_ok=True)
    open(os.path.join(work, f), 'w').write(code + '\n')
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
    if (spec[5:] if spec.startswith('node:') else spec) in mocked_bare:
        continue
    if '__shims/' + rel in shim_files:
        args += ['--alias', f'{spec}=__shims/{rel}']
# A bare specifier resolves to one file per specifier; the nearest node_modules wins, so the
# first importer's resolution names it (one copy of each package in these projects).
bound = {}
for (_, spec), path in sorted(packages.items()):
    bound.setdefault(spec, path)
for spec, path in sorted(bound.items()):
    args += ['--alias', f'{spec}={path}']
print('\n'.join(args))
