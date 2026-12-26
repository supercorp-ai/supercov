"""same.py <plain> <one> <today> <authored-sources.json>
The errors of `one` are plain's; its code is today's."""
import json, sys
plain, one, today = ([json.loads(l) for l in open(p)] for p in sys.argv[1:4])
copies = set(json.load(open(sys.argv[4])))
bad = []
for p, o, t in zip(plain, one, today):
    assert p['name'] == o['name'] == t['name']
    if p['errors'] != o['errors'] or p['thrown'] != o['thrown']: bad.append(('errors', p, o))
    if t['code'] != o['code']: bad.append(('code', t, o))
changed = [p['name'] for p in plain if p['name'] in copies]
hidden = sum(1 for p, t in zip(plain, today) if set(p['errors']) - set(t['errors']))
added = sum(1 for p, t in zip(plain, today) if set(t['errors']) - set(p['errors']))
print('SAME' if not bad and len(plain) == len(one) == len(today) else 'DIFFERENT', len(plain), 'files,', len(changed), 'of them copies;', sum(bool(p['errors']) for p in plain), 'with errors,', sum(len(p['errors']) for p in plain), 'errors; a program of the copies misses errors in', hidden, 'files and adds some in', added)
for what, a, b in bad[:6]:
    print('  ', what, a['name'], a['code'], b['code'], a['length'], b['length'], a['thrown'][:300], b['thrown'][:300])
    if what == 'errors': print('      plain:', [e[:260] for e in a['errors'] if e not in b['errors']][:3]); print('      one  :', [e[:260] for e in b['errors'] if e not in a['errors']][:3])
sys.exit(1 if bad else 0)
