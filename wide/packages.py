"""packages.py <root>: JaCoCo's `includes` for the project's own packages."""
import os, re, sys
found = set()
for folder, folders, files in os.walk(sys.argv[1]):
    folders[:] = [f for f in folders if not f.startswith('.') and f not in ('build', 'target', 'node_modules')]
    if 'src' not in folder.split(os.sep) or re.search(r'/src/[^/]*[tT]est', folder): continue
    for file in files:
        if not file.endswith(('.java', '.kt')): continue
        m = re.search(r'^\s*package\s+([\w.]+)', open(os.path.join(folder, file), errors='replace').read(), re.M)
        if m: found.add('.'.join(m.group(1).split('.')[:3]))
found = {p for p in found if not any(p != q and p.startswith(q + '.') for q in found)}
print(':'.join(sorted(p + '.*' for p in found)))
