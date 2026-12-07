"""Name the function behind `AT <id>` in Lean's output: `<file>:<line> <function>`, from the
linked program's dispatch (module bases) and each module's function comments."""
import glob, os, re, sys

gen, out = sys.argv[1:3]
prog = open(os.path.join(gen, 'Generated', 'Program.lean')).read()
LEAF = r'(M_\w+)\.dispatchL ⟨progDispatch fuel, mods\[(?:inst \* moduleCount \+ )?(\d+)\]!, (?:inst \* progSize \+ )?(\d+)⟩'
bases = sorted((int(b), m) for m, _, b in re.findall(LEAF, prog))


mods = [m for m, _, _ in re.findall(LEAF, prog)]
order = {int(i): m for m, i, _ in re.findall(LEAF, prog)}
MODULE_BODY = 1000000000
# Spawned instances of the program: instance i's functions are i * progSize + g, its modules
# i * moduleCount + k.
size = re.search(r'def progSize : Nat := (\d+)', prog)
count = re.search(r'def moduleCount : Nat := (\d+)', prog)
PROG_SIZE = int(size.group(1)) if size else None
MODULE_COUNT = int(count.group(1)) if count else None


def name(gid):
    if gid >= MODULE_BODY:
        k = gid - MODULE_BODY
        if MODULE_COUNT:
            k %= MODULE_COUNT
        m = order.get(k)
        return f'module {m[2:] if m else gid - MODULE_BODY} (top-level code)'
    if PROG_SIZE:
        gid %= PROG_SIZE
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
