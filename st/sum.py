import json, sys, collections
def rows(p): return [json.loads(l) for l in open(p) if l.strip()]
named = [(n.split('=', 1)[0], rows(n.split('=', 1)[1])) for n in sys.argv[1:]]
for name, r in named:
    print(f"== {name}: {len(r)} compiles; roots added {sum(x['root'] for x in r)}; text known before {sum(x['was'] for x in r)}; known and changed {sum(x['was'] and x['changed'] for x in r)}; "
          f"new programs {sum(x.get('fresh', False) for x in r)}; made again after emit {sum(x.get('again', False) for x in r)}; program {sum(x.get('program', 0) for x in r):.0f} ms, emit {sum(x.get('emit', 0) for x in r):.0f} ms")
    print('   by structure reuse:', {str(k): (n, round(ms)) for k, (n, ms) in (lambda c: c)( {k: (sum(1 for x in r if x.get('fresh') and x.get('reused') == k), sum(x.get('program', 0) for x in r if x.get('fresh') and x.get('reused') == k)) for k in {x.get('reused') for x in r}}).items()})
    kinds = collections.Counter(('root' if x['root'] else 'known') + (' spec' if x['file'].endswith('.spec.ts') else ' other') + (' was' if x['was'] else ' new') + (' changed' if x['changed'] else '') for x in r)
    print('  ', dict(kinds))
    shown = 0
    for x in r:
        if x['was'] and x['changed'] and shown < 6:
            shown += 1; print('   changed:', x['file'], x.get('at'), x.get('lengths'), repr(x.get('before'))[:120], '->', repr(x.get('after'))[:120])
if len(named) > 1:
    a, b = (dict((x['file'], x) for x in r) for _, r in named[:2])
    print('only in', named[1][0], [f for f in b if f not in a][:20], len([f for f in b if f not in a]))
    print('only in', named[0][0], [f for f in a if f not in b][:20], len([f for f in a if f not in b]))
    more = [f for f in b if f in a and b[f]['root'] and not a[f]['root']]
    print('root only in', named[1][0], len(more), more[:30])
