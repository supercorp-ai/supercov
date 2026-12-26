"""Verdicts of mutation_test against ours, on the changes both make.

usage: verdicts_mt.py <their junit xml> <our json> <package dir>

Its report names a line and a rule, not a column, so a line on which one of the
two makes the same change more than once only counts when each side's verdicts
there are all the same.
"""

import json
import re
import sys
import xml.etree.ElementTree as xml
from collections import Counter, defaultdict
from pathlib import Path

# (rule, number of the replacement) and what our description of that change is.
SAME = {
    ('builtin.and', 0): '&& → ||', ('builtin.or', 0): '|| → &&',
    ('builtin.op.eq', 0): '== → !=', ('builtin.op.neq', 0): '!= → ==',
    ('builtin.op.leq', 1): '<= → <', ('builtin.op.geq', 1): '>= → >',
    ('builtin.arith.add', 0): '+ → -', ('builtin.arith.sub', 0): '- → +',
    ('builtin.arith.mul', 0): '* → /', ('builtin.arith.div', 0): '/ → *',
    ('builtin.if', 0): 'negate', ('builtin.function.removeVoidCall1', 0): 'remove',
    ('builtin.function.removeVoidCall2', 0): 'remove',
}


def main():
    package = Path(sys.argv[3])
    theirs, ours, left, sources = defaultdict(list), defaultdict(list), Counter(), {}
    for case in xml.parse(sys.argv[1]).iter('testcase'):
        name = re.fullmatch(r'Line(\d+)_(.*)_(\d+)', case.get('name'))
        rule = name[2], int(name[3])
        problem = [child.get('type') for child in case if child.tag in ('failure', 'error')]
        status = problem[0] if problem else 'detected'
        if rule not in SAME:
            left[rule[0]] += 1
            continue
        theirs[case.get('classname'), int(name[1]), SAME[rule]].append(status)
    for m in json.load(open(sys.argv[2]))['mutants']:
        file = m['file']
        if file not in sources:
            sources[file] = (package / file).read_text()
        source = sources[file]
        what, line = m['description'], m['line']
        if m['operator'] in ('negate-condition', 'void-call'):
            # Its pattern starts at the space before `if`, or at the `{`, `}` or `;` before the call.
            what = 'negate' if m['operator'] == 'negate-condition' else 'remove'
            before = source[:m['start']]
            if what == 'negate':
                word = re.search(r'\sif\s*\(\s*$', before)
                if not word:
                    continue
                at = word.start()
            else:
                at = len(before.rstrip()) - 1
            line = source.count('\n', 0, at) + 1
        ours[file, line, what].append(m)
    found = lambda status: status in ('detected', 'timeout', 'killed')
    table, rows, unclear = Counter(), [], 0
    for key in sorted(theirs.keys() & ours.keys()):
        a, b = theirs[key], [m['status'] for m in ours[key]]
        if len(a) != len(b) or len({*map(found, a)}) > 1 or len({*map(found, b)}) > 1:
            if not (len({*map(found, a)}) == 1 and {*map(found, a)} == {*map(found, b)}):
                unclear += 1
                print('  unclear', key, a, b)
                continue
        table[a[0], b[0]] += 1
        if found(a[0]) != found(b[0]):
            rows.append((key, a[0], b[0], ours[key][0].get('killer'), ours[key][0].get('message')))
    print('mutation_test: its verdicts', dict(Counter(status for group in theirs.values() for status in group)),
          'of changes we make too; rules we have no counterpart for', dict(left))
    print('same change (theirs, ours)', dict(table), 'unclear', unclear)
    print('only theirs', sorted(key for key in theirs.keys() - ours.keys())[:12])
    for row in rows:
        print('  DIFFERENT', row)


main()
