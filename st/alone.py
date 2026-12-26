"""alone.py <repository> <tsc>: for each configuration of the repository whose files stand alone (isolatedModules or
verbatimModuleSyntax, no emitDecoratorMetadata): the code TypeScript prints with everything looked up, and with nothing"""
import json, os, re, shutil, subprocess, sys, time
root, tsc = os.path.realpath(sys.argv[1]), sys.argv[2]
configs = [c for c in subprocess.run(['git', 'ls-files', '--', '*tsconfig*.json'], cwd=root, stdout=subprocess.PIPE, text=True).stdout.splitlines() if not re.search(r'(^|/)(fixtures?|__fixtures__|templates?|template-[^/]*|playground|examples?)(/|$)', c)]
ALONE = '--noCheck --noEmitOnError false --declaration false --declarationMap false --composite false --incremental false --listEmittedFiles true --noEmit false --emitDeclarationOnly false'.split()
def tree(at):
    found = {}
    for base, dirs, names in os.walk(at):
        for n in names:
            p = os.path.join(base, n)
            if re.search(r'\.[cm]?jsx?(\.map)?$', n): found[os.path.relpath(p, at)] = open(p, 'rb').read()
    return found
total = [0, 0, 0, 0.0, 0.0, 0]
skipped = again = 0
for config in configs[:120]:
    shown = subprocess.run(['node', tsc, '-p', config, '--showConfig'], cwd=root, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True).stdout
    try: options = json.loads(shown[shown.index('{'):]).get('compilerOptions', {})
    except ValueError: continue
    if not (options.get('isolatedModules') or options.get('verbatimModuleSyntax')) or options.get('emitDecoratorMetadata'): continue
    jsx = not options.get('verbatimModuleSyntax') and 'jsx' in options
    if jsx: skipped += 1; continue
    trees, took = [], []
    for more in ([], ['--noResolve', 'true', '--noLib', 'true', '--types', '']):
        out = '/tmp/alone-out'; shutil.rmtree(out, ignore_errors=True)
        start = time.time()
        subprocess.run(['node', tsc, '-p', config, *ALONE, '--outDir', out, '--rootDir', root, *more], cwd=root, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
        took.append(time.time() - start); trees.append(tree(out))
    whole, alone = trees
    wrong = [f for f in alone if f in whole and alone[f] != whole[f]]; missing = [f for f in whole if f not in alone]; extra = [f for f in alone if f not in whole]
    total[0] += 1; total[1] += len(whole); total[2] += len(wrong); total[3] += took[0]; total[4] += took[1]; total[5] += len(missing)
    again += bool(missing)
    if wrong or extra: print(f'   DIFFERENT {config}: {len(wrong)} of {len(alone)} files, {len(extra)} extra', wrong[:3], extra[:3], flush=True)
    for f in wrong[:2]:
        a, b = whole[f].decode(errors='replace').splitlines(), alone[f].decode(errors='replace').splitlines()
        for x, y in zip(a, b):
            if x != y: print('      whole:', x[:200]); print('      alone:', y[:200]); break
print(f'{os.path.basename(root)}: {total[0]} configurations, {total[1]} files of code, {total[2]} differ, {total[5]} only there by an import, in {again} of them ({skipped} left out for JSX); {total[3]:.1f} s with all looked up, {total[4]:.1f} s without', flush=True)
