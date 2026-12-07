"""One line of run.sh's IR_ONLY record: per module of a test file, its generated Lean (hash, bytes)
and what translating it and writing its IR took.

Usage: ir_cost.py <test file> <Generated dir> <translate.jsonl> <translate wall ms>
"""
import hashlib, json, os, sys

test, gen, translated, translate_ms = sys.argv[1:5]
micros = {}
for line in open(translated):
    r = json.loads(line)
    if 'init' in r and 'module' in r:
        micros[r['module']] = r['micros']
mods = []
for f in sorted(os.listdir(gen)):
    if f.startswith('M_') and f.endswith('.lean'):
        b = open(os.path.join(gen, f), 'rb').read()
        m = f[:-5]
        mods.append({'hash': hashlib.sha256(b).hexdigest()[:24], 'name': m, 'bytes': len(b),
                     'micros': micros.get(m, 0)})
print(json.dumps({'file': test, 'translate_ms': int(translate_ms),
                  'program_bytes': os.path.getsize(os.path.join(gen, 'Program.lean')), 'modules': mods}))
