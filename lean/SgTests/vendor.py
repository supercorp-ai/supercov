"""Stage npm packages as translated modules: copy a package's ES module build into
<stage>/vendor/<pkg>/ (as .ts, extensionless relative imports given `.js`), and point the bare
imports of it in <stage>/src and <stage>/tests at that copy.
    python3 vendor.py <repo> <stage> <pkg>:<dir of its ESM build>:<entry> …"""
import os, re, sys, shutil
repo, stage, specs = sys.argv[1], sys.argv[2], sys.argv[3:]
rel_import = re.compile(r"""(from\s+|import\s*\(\s*|import\s+)(['"])(\.{1,2}/[^'"]+)\2""")
def add_js(m):
    p = m.group(3)
    if not re.search(r'\.(js|mjs|ts|json)$', p): p += '.js'
    return f"{m.group(1)}{m.group(2)}{p}{m.group(2)}"
for spec in specs:
    pkg, d, entry = spec.split(':')
    src = os.path.join(repo, 'node_modules', pkg, d)
    dst = os.path.join(stage, 'vendor', pkg)
    for root, _, files in os.walk(src):
        for f in files:
            if not f.endswith('.js'): continue
            text = open(os.path.join(root, f)).read()
            out = os.path.join(dst, os.path.relpath(root, src), f[:-3] + '.ts')
            os.makedirs(os.path.dirname(out), exist_ok=True)
            open(out, 'w').write(rel_import.sub(add_js, text))
    target = os.path.join(stage, 'vendor', pkg, entry)
    bare = re.compile(r"""(from\s+)(['"])""" + re.escape(pkg) + r"""\2""")
    for top in ('src', 'tests'):
        for root, _, files in os.walk(os.path.join(stage, top)):
            for f in files:
                if not f.endswith('.ts'): continue
                p = os.path.join(root, f)
                text = open(p).read()
                if not bare.search(text): continue
                r = os.path.relpath(target, root)
                if not r.startswith('.'): r = './' + r
                open(p, 'w').write(bare.sub(lambda m: f"{m.group(1)}{m.group(2)}{r[:-3]}.js{m.group(2)}", text))
