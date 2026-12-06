"""The files a run may read, as a Lean list literal of (absolute path, text): the project's
package.json."""
import os, sys

root = os.path.realpath(sys.argv[1])


def lean_str(text):
    out = []
    for ch in text:
        if ch == '\\':
            out.append('\\\\')
        elif ch == '"':
            out.append('\\"')
        elif ch == '\n':
            out.append('\\n')
        elif ch == '\t':
            out.append('\\t')
        elif ord(ch) < 0x20:
            out.append('\\x%02x' % ord(ch))
        else:
            out.append(ch)
    return '"' + ''.join(out) + '"'


entries = []
for rel in ['package.json']:
    p = os.path.join(root, rel)
    if os.path.isfile(p):
        entries.append(f'({lean_str(p)}, {lean_str(open(p, encoding="utf-8").read())})')
print('[' + ', '.join(entries) + ']')
