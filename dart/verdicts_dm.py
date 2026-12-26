"""Verdicts of t09tanaka's dart_mutant against ours, on the changes both make.

usage: verdicts_dm.py <their json> <our json> <package dir>
"""

import json
import re
import sys
from collections import Counter
from pathlib import Path

SAME = {'RemoveCall': {'void-call'}, 'LogicalOperator': {'logical'}, 'BooleanLiteral': {'bool-literal'},
        'EqualityOperator': {'equality', 'relational'}, 'ArithmeticOperator': {'arithmetic'}, 'UpdateOperator': {'incdec'},
        'UnaryOperator': {'remove-not', 'unary-minus'}, 'ReturnValue': {'return-value'}, 'NullCoalescing': {'null-coalesce'},
        'ConditionalExpression': {'negate-condition'}}
their = json.load(open(sys.argv[1]))['files']
ours = json.load(open(sys.argv[2]))['mutants']
package = Path(sys.argv[3])
squeeze = lambda text: re.sub(r'[\s();]', '', text)
table, rows, left = Counter(), [], Counter()
for name, file in their.items():
    source = (package / name).read_text()
    starts = [0] + [i + 1 for i, c in enumerate(source) if c == '\n']
    offset = lambda at: starts[at['line'] - 1] + at['column'] - 1
    for m in file['mutants']:
        start, end = offset(m['location']['start']), offset(m['location']['end'])
        found = [o for o in ours if o['file'] == name and o['operator'] in SAME.get(m['mutatorName'], ())
                 and start <= o['start'] and o['end'] <= end + 1 and abs((end - start) - (o['end'] - o['start'])) <= 3]
        if m['mutatorName'] in ('EqualityOperator', 'ArithmeticOperator', 'LogicalOperator'):
            new = m.get('replacement', '')
            found = [o for o in found if o['description'].split('→')[-1].strip() in new]
        if len(found) != 1:
            left[m['mutatorName'], len(found)] += 1
            continue
        a, b = m['status'], found[0]['status']
        table[a, b] += 1
        if (a in ('Killed', 'Timeout')) != (b in ('killed', 'timeout')):
            rows.append((name, m['location']['start'], m['mutatorName'], m.get('replacement', '')[:60], a, b, found[0].get('killer'), found[0].get('message')))
print('same change', dict(table))
print('no counterpart', dict(left))
for row in rows:
    print('  DIFFERENT', row)
