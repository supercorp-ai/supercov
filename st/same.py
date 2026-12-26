"""same.py <plain> <hooked>: whether two of proof.cjs's outputs are the same"""
import json, re, sys
a, b = (open(p).read().splitlines() for p in sys.argv[1:3])
differ = [(x, y) for x, y in zip(a, b) if x != y]
codes = {}
for line in a:
    for code in re.findall(r'TS\d+', json.loads(line)['error']): codes[code] = codes.get(code, 0) + 1
print('SAME' if len(a) == len(b) and not differ else 'DIFFERENT', len(a), len(b), 'differing', len(differ), 'errors', sum(codes.values()), 'of', len(codes), 'kinds', sorted(codes.items(), key=lambda i: -i[1])[:12])
for x, y in differ[:6]:
    x, y = json.loads(x), json.loads(y)
    print(' ', x['name'], x['code'], y['code'], x['length'], y['length']); print('   plain :', x['error'][:600]); print('   hooked:', y['error'][:600])
sys.exit(1 if differ or len(a) != len(b) else 0)
