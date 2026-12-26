"""Checks who gets credit on the fixture. usage: credit.py <report.json> <fixture dir> <tests run>"""

import json
import sys
from pathlib import Path

report = json.loads(Path(sys.argv[1]).read_text())
work = (Path(sys.argv[2]) / 'lib/src/work.dart').read_text().splitlines()
control = (Path(sys.argv[2]) / 'lib/src/control.dart').read_text().splitlines()
line = lambda lines, text: next(i for i, row in enumerate(lines, 1) if text in row)
tests = {}
for test in report['tests']:
    tests.setdefault((test['kind'], test['name']), []).append(test)


def reached(name, file, number, kind='test'):
    return any(number in test['lines'].get(file, []) for test in tests[kind, name])


seven = line(work, 'return 7;')
timer, body, loops = line(work, 'into.add(1)'), line(work, 'total += i * i'), line(control, 'for (var i = 0, j = n')
checks = {
    'a timer that fires in the next test belongs to the test that set it': reached('async leaves a timer', 'lib/src/work.dart', timer),
    'and not to the test it fires in': not reached('async runs while the timer fires', 'lib/src/work.dart', timer),
    'work in another isolate belongs to the test that waits for it': reached('async isolate', 'lib/src/work.dart', body),
    'and to no other': sum(reached(name, 'lib/src/work.dart', body) for kind, name in tests if kind == 'test') == 1,
    'setUpAll has a scope of its own': any(loops in test['lines'].get('lib/src/control.dart', [])
                                             for (kind, _), rows in tests.items() if kind == 'setup' for test in rows),
    'a test after setUpAll does not get its lines': not reached('constants', 'lib/src/control.dart', loops),
    'a test that runs the same lines again gets them': reached('control loops', 'lib/src/control.dart', loops),
    'what runs while the file loads has a scope of its own': any(seven in test['lines'].get('lib/src/work.dart', [])
                                                                 for (kind, _), rows in tests.items() if kind == 'load' for test in rows),
    'and no test gets it': not any(seven in test['lines'].get('lib/src/work.dart', [])
                                   for (kind, _), rows in tests.items() if kind == 'test' for test in rows),
    'each run of a test is listed once': report['totals']['tests'] == int(sys.argv[3]),
    'setUp and tearDown belong to their test': all(any('lib/src/model.dart' in t['lines'] for t in tests['test', name])
                                                     for name in ('arrow main adds', 'arrow main retried')),
}
for text, ok in checks.items():
    print('  ok  ' if ok else '  WRONG', text)
