"""Compares verdicts mutant by mutant. usage: verdicts.py <their json> <our json>"""

import json
import sys
from collections import Counter


def load(path):
    out = {}
    for m in json.load(open(path))['mutants']:
        out[m['file'], m['line'], m['column'], m['operator'], m['description']] = m
    return out


FOUND = {'killed', 'timeout', 'killedByGolden'}
MISSED = {'survived', 'no coverage', 'noCoverage', 'noTests', 'no tests'}


def kind(status):
    return 'found' if status in FOUND else 'missed' if status in MISSED else status


theirs, ours = load(sys.argv[1]), load(sys.argv[2])
both = theirs.keys() & ours.keys()
print('theirs', len(theirs), Counter(m['status'] for m in theirs.values()))
print('ours', len(ours), Counter(m['status'] for m in ours.values()))
print('both', len(both), 'only theirs', len(theirs.keys() - both), 'only ours', len(ours.keys() - both))
for key in sorted(theirs.keys() - both)[:20]:
    print('  only theirs', key, theirs[key]['status'])
for key in sorted(ours.keys() - both)[:20]:
    print('  only ours', key, ours[key]['status'])
table = Counter((kind(theirs[key]['status']), kind(ours[key]['status'])) for key in both)
print(dict(table))
for key in sorted(both):
    a, b = theirs[key], ours[key]
    if kind(a['status']) != kind(b['status']):
        print('  DIFFERENT', key, 'theirs', a['status'], a.get('killedBy') or a.get('reason'), '| ours', b['status'], b.get('killer'), b.get('message'))
