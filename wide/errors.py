import os, re, sys
log, root, out = sys.argv[1:4]
text = re.sub(r'\x1b\[[0-9;]*m', '', open(log, errors='replace').read())
seen, lines = set(), []
patterns = [
    r'^\[ERROR\] (?:file://)?(/\S+?\.(?:java|kt)):\[(\d+),(\d+)\] (.*)$',
    r'^\[ERROR\] (?:file://)?(/\S+?\.(?:java|kt)):(\d+):(\d+) (.*)$',
    r'^(?:e: )?(?:file://)?(/\S+?\.(?:java|kt)): \((\d+), (\d+)\): (.*)$',
    r'^e: (?:file://)?(/\S+?\.(?:java|kt)):(\d+):(\d+) (.*)$',
    r'^(/\S+?\.(?:java|kt)):(\d+):()\s*error: (.*)$',
]
for line in text.splitlines():
    for pattern in patterns:
        m = re.match(pattern, line.strip())
        if not m: continue
        path, row, column, message = m.groups()
        relative = re.sub(r'^.*/\.supercov/workspaces[^/]*/workspace/[^/]+/', '', path)
        if (relative, row, message) in seen: break
        seen.add((relative, row, message))
        try: source = open(os.path.join(root, relative), errors='replace').read().splitlines()[int(row) - 1].strip()
        except Exception as e: source = f'({e})'
        lines.append(f'{relative}:{row}:{column}: {message[:160]}\n      | {source[:220]}')
        break
open(out, 'w').write('\n'.join(lines) + '\n')
print(len(lines))
