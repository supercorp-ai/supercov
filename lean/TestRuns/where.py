"""Name the function behind `AT <id>` in Lean's output: `<file>:<line> <function>`, from the
linked program's dispatch (module bases) and each module's function comments."""
import glob, os, re, sys

gen, out = sys.argv[1:3]
prog = open(os.path.join(gen, 'Generated', 'Program.lean')).read()
bases = sorted((int(b), m) for m, b in re.findall(r'(M_\w+)\.dispatchL ⟨progDispatch fuel, mods\[\d+\]!, (\d+)⟩', prog))


mods = [m for m, _ in re.findall(r'(M_\w+)\.dispatchL ⟨progDispatch fuel, mods\[(\d+)\]!', prog)]
order = {int(i): m for m, i in re.findall(r'(M_\w+)\.dispatchL ⟨progDispatch fuel, mods\[(\d+)\]!', prog)}
MODULE_BODY = 1000000000


def name(gid):
    if gid >= MODULE_BODY:
        m = order.get(gid - MODULE_BODY)
        return f'module {m[2:] if m else gid - MODULE_BODY} (top-level code)'
    mod, base = None, 0
    for b, m in bases:
        if b <= gid:
            mod, base = m, b
    if mod is None:
        return f'function {gid}'
    src = open(os.path.join(gen, 'Generated', mod + '.lean')).read()
    m = re.search(r'/-- fn `([^`]*)` line (\d+) -/\ndef f%d ' % (gid - base), src)
    where = mod[2:]
    return f'{where}:{m.group(2)} {m.group(1)}' if m else f'{where} f{gid - base}'


text = open(out).read()
open(out, 'w').write(re.sub(r' AT (\d+)$', lambda m: ' AT ' + name(int(m.group(1))), text, flags=re.M))
