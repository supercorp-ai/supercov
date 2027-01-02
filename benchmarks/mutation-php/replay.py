"""Run individual PHPUnit tests with one source change at a time."""
import hashlib
import json
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
from xml.etree import ElementTree


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(project, name, target):
    selector = '/' + '^' + re.escape(name).replace('/', r'\/') + '$/'
    cmd = ['php', '-d', 'disable_functions=pcntl_fork',
           'vendor/bin/phpunit', '--no-coverage', '--do-not-cache-result',
           '--filter', selector, '--log-junit', str(target)]
    result = sp.run(cmd, cwd=project, stdout=sp.PIPE, stderr=sp.STDOUT, timeout=60)
    if not target.is_file():
        raise RuntimeError(result.stdout.decode(errors='replace')[-500:])
    cases = ElementTree.parse(target).findall('.//testcase')
    assert len(cases) == 1, (name, len(cases))
    case, = cases
    assert case.get('class') + '::' + case.get('name') == name, case.attrib
    assert case.find('skipped') is None
    status = [c.tag for c in case if c.tag in {'failure', 'error'}]
    assert len(status) < 2 and bool(result.returncode) == bool(status)
    return dict(name=name, exit=result.returncode, status=status or ['passed'],
                problem=[c.get('type') for c in case if c.tag in status],
                output=hashlib.sha256(result.stdout).hexdigest(),
                report=digest(target))


def replay(project, temp, prepare):
    inputs = Path(__file__).with_name('psr7-tests.json')
    spec = json.loads(inputs.read_text())
    for file, value in spec['sources'].items():
        assert digest(project / file) == value
    tests = sorted({name for row in spec['cases'] for name in row['tests']})
    results = dict(inputs=digest(inputs), controls=[], mutants=[])
    if not prepare:
        results['lock'] = digest(project / 'composer.lock')
    for rep in range(2):
        if not prepare:
            for i, name in enumerate(tests):
                control = run(project, name, temp / f'base-{rep}-{i}.xml')
                assert control['status'] == ['passed']
                results['controls'].append(control)
        for i, row in enumerate(spec['cases']):
            path = project / row['file']
            original = path.read_bytes()
            new = original[:row['at']] + row['change'].encode() + original[row['end']:]
            assert new != original and digest(path) == spec['sources'][row['file']]
            copy = temp / f'change-{i}-{rep}.php'
            copy.write_bytes(new)
            sp.run(['php', '-l', str(copy)], check=True, stdout=sp.DEVNULL)
            if prepare:
                continue
            try:
                path.write_bytes(new)
                assert digest(path) == digest(copy)
                observed = [run(project, name, temp / f'{rep}-{i}-{j}.xml')
                            for j, name in enumerate(row['tests'])]
                results['mutants'].append(dict(index=i, operator=row['operator'],
                                               digest=digest(copy), cases=observed))
            finally:
                path.write_bytes(original)
            assert digest(path) == spec['sources'][row['file']]
    return results


if __name__ == '__main__':
    check = sys.argv[2:] == ['--check']
    with tempfile.TemporaryDirectory() as work:
        result = replay(Path(sys.argv[1]).resolve(), Path(work), check)
    if not check:
        Path('replay.json').write_text(json.dumps(result, indent=2) + '\n')
        assert all(t['exit'] for row in result['mutants'] for t in row['cases'])
