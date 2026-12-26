"""Every tool on one project and one machine: usage bench.py <project> <out> <step>...

Steps: coverage:<rounds>[:<kinds>[:clean]]     plain, --coverage, branch coverage and the prototype
       mutant-dry   mt-dry                    mutants each would make
       ours|mutant|dm|mt:<seconds>[:<files>]  mutation runs from a clean checkout, then after an
                                              edit of one file (the first named), on that file alone
       ours-all:<seconds>                     the prototype on the whole package
       verdicts                               each rival's verdicts against ours
"""

import json
import shutil
import subprocess
import sys
from pathlib import Path

import common
from common import Bench

MUTANT = 'https://github.com/dmkasperski/mutant'
MUTANT_COMMIT = 'bcd0234b1a1f21318011e2da87cc589fcf64035f'


HERE = Path(__file__).resolve().parent
COPIES = Path('/tmp/supercov-dart')


def prototype(bench):
    """Builds the prototype once per job."""
    tool = common.WORK / 'supercov_dart'
    if not tool.exists():
        shutil.copytree(HERE / 'proto', common.WORK / 'proto', dirs_exist_ok=True)
        for args in (['pub', 'get'], ['compile', 'exe', 'bin/supercov_dart.dart', '-o', tool]):
            subprocess.run(['dart', *map(str, args)], cwd=common.WORK / 'proto', check=True, stdout=subprocess.DEVNULL)
    return tool


def lib_files(package):
    return sorted(str(path.relative_to(package)) for path in (package / 'lib').rglob('*.dart'))


def mutated(bench):
    """The files the prototype found something to change in, if it ran before."""
    report = bench.out / 'ours-mutate' / 'mutants.json'
    return sorted({m['file'] for m in json.loads(report.read_text())['mutants']}) if report.exists() else []


def coverage(bench, rounds, kinds='plain,coverage,branch,ours', only=''):
    kinds = kinds.split(',')
    tool = prototype(bench)
    for number in range(1, rounds + 1):
        # Each kind stands at each place once in four rounds.
        turn = (number - 1) % len(kinds)
        for kind in kinds[turn:] + kinds[:turn]:
            root, package = bench.checkout(f'{kind}-{number}')
            ours = [tool, 'coverage', '--out', bench.out / 'ours', '--', *bench.test_command('plain')]
            command = ours if kind == 'ours' else bench.test_command(kind)
            bench.run(f'{kind}/clean/{number}', command, package, tail=3 if kind == 'ours' else 0)
            if only != 'clean':
                bench.edit(package, number)
                bench.run(f'{kind}/edit/{number}', command, package)
            if kind == 'ours':
                bench.discard(root)
                shutil.rmtree(COPIES, ignore_errors=True)
                continue
            lcov = package / 'coverage' / 'lcov.info'
            if kind != 'plain' and number == 1:
                if lcov.exists():
                    target = bench.out / f'lcov-{kind}.info'
                    shutil.copy(lcov, target)
                    text = target.read_text()
                    bench.note(f'{kind}/lcov', files=text.count('SF:'), lines=text.count('\nDA:'),
                               branches=text.count('\nBRDA:'))
                else:
                    bench.note(f'{kind}/lcov', missing=True)
            bench.discard(root)
        theirs = [bench.out / f'lcov-{kind}.info' for kind in ('branch', 'coverage')]
        theirs = next((path for path in theirs if path.exists()), None)
        if number == 1 and theirs and 'ours' in kinds:
            print(f'== lines and blocks against {theirs.name}', flush=True)
            subprocess.run([sys.executable, HERE / 'compare.py', theirs, bench.out / 'ours' / 'lcov.info',
                            bench.source / bench.project['package'], bench.out / 'compare.json',
                            bench.out / 'ours' / 'report.json'])


def activate(bench, tool):
    if tool == 'mutant':
        bench.run('mutant/install', ['dart', 'pub', 'global', 'activate', '--source', 'git', MUTANT,
                                     '--git-ref', MUTANT_COMMIT], bench.source)
    elif tool == 'dart_mutant':
        bench.run('dart_mutant/install', ['dart', 'pub', 'global', 'activate', 'dart_mutant', '0.2.2'], bench.source)
    elif tool == 'mutation_test':
        bench.run('mutation_test/install', ['dart', 'pub', 'global', 'activate', 'mutation_test', '1.8.1'], bench.source)


def mutant_dry(bench):
    activate(bench, 'mutant')
    root, package = bench.checkout('mutant-dry')
    reports = bench.out / 'mutant-dry'
    bench.run('mutant/dry', ['mutant', 'run', '--all', '--dry-run', '--report-dir', reports], package, tail=12)
    bench.discard(root)


def edited(bench, files):
    return files.split(',')[0] or bench.project['edit']


def ours(bench, seconds, files=''):
    """The prototype's mutation testing, then again on one edited file."""
    tool = prototype(bench)
    root, package = bench.checkout('ours')
    scope = ['--files', files] if files else []
    command = bench.test_command('plain')
    bench.run('ours/mutate/clean', [tool, 'mutate', '--out', bench.out / 'ours-mutate', *scope, '--', *command],
              package, timeout=int(seconds), tail=25)
    bench.edit(package, 1, edited(bench, files))
    bench.run('ours/mutate/edit', [tool, 'mutate', '--out', bench.out / 'ours-mutate-edit',
                                   '--files', edited(bench, files), '--', *command],
              package, timeout=int(seconds), tail=12)
    bench.discard(root)
    shutil.rmtree(COPIES, ignore_errors=True)


def ours_all(bench, seconds):
    tool = prototype(bench)
    root, package = bench.checkout('ours-all')
    bench.run('ours/mutate/all', [tool, 'mutate', '--out', bench.out / 'ours-mutate-all', '--', *bench.test_command('plain')],
              package, timeout=int(seconds), tail=25)
    bench.discard(root)
    shutil.rmtree(COPIES, ignore_errors=True)


def mutant(bench, seconds, files=''):
    activate(bench, 'mutant')
    root, package = bench.checkout('mutant')
    scope = []
    for name in filter(None, files.split(',')):
        scope += ['--files', name]
    bench.run('mutant/clean', ['mutant', 'run', *(scope or ['--all']), '--report-dir', bench.out / 'mutant'], package,
              timeout=int(seconds), tail=40)
    bench.edit(package, 1, edited(bench, files))
    bench.run('mutant/edit', ['mutant', 'run', '--files', edited(bench, files), '--report-dir', bench.out / 'mutant-edit'],
              package, timeout=int(seconds), tail=12)
    bench.discard(root)


def dart_mutant(bench, seconds, files=''):
    """t09tanaka's dart_mutant, with a plan that gives every file all the tests."""
    activate(bench, 'dart_mutant')
    root, package = bench.checkout('dart_mutant')
    tests = sorted(str(path.relative_to(package)) for path in (package / 'test').rglob('*_test.dart'))

    def run(label, names, report):
        plan = bench.out / f'dart_mutant-plan-{label}.json'
        plan.write_text(json.dumps({'version': 1, 'targets': [{'file': name, 'tests': tests} for name in names]}))
        bench.run(f'dart_mutant/{label}', ['dart_mutant', 'run', '--plan', plan, '--jobs', '4', '--report', report],
                  package, timeout=int(seconds), tail=40)

    run('clean', [name for name in files.split(',') if name] or mutated(bench) or lib_files(package),
        bench.out / 'dart_mutant.json')
    bench.edit(package, 1, edited(bench, files))
    run('edit', [edited(bench, files)], bench.out / 'dart_mutant-edit.json')
    bench.discard(root)


def mutation_test_config(bench, names):
    """The XML file a Flutter package needs, since the default command is `dart test`."""
    command = 'flutter test --no-pub' if bench.project['flutter'] else ' '.join(bench.test_command())
    config = bench.out / 'mutation_test.xml'
    files = ''.join(f'    <file>{name}</file>\n' for name in names)
    config.write_text('<?xml version="1.0" encoding="UTF-8"?>\n<mutations version="1.1">\n'
                      f'  <files>\n{files}  </files>\n  <commands>\n'
                      f'    <command name="tests" expected-return="0" timeout="120">{command}</command>\n'
                      '  </commands>\n</mutations>\n')
    return config


def mutation_test(bench, dry, seconds=600, files=''):
    activate(bench, 'mutation_test')
    root, package = bench.checkout('mutation_test')
    names = [name for name in files.split(',') if name] or (not dry and mutated(bench)) or lib_files(package)

    def run(label, names):
        # Rules given with --rules replace the builtin ones, so the config goes in as an input file.
        config = mutation_test_config(bench, names)
        bench.run(f'mutation_test/{label}', ['dart', 'pub', 'global', 'run', 'mutation_test',
                                             *(['--dry'] if dry else []), '-o', bench.out / f'mutation_test-{label}',
                                             '-f', 'all', config], package, timeout=int(seconds), tail=30)

    run('dry' if dry else 'clean', names)
    if not dry:
        bench.edit(package, 1, edited(bench, files))
        run('edit', [edited(bench, files)])
    bench.discard(root)


def verdicts(bench):
    """Compares what each rival said with what the prototype said, on the changes both make."""
    ours = bench.out / 'ours-mutate' / 'mutants.json'
    package = bench.source / bench.project['package']
    for script, pattern, extra in (('verdicts.py', 'mutant/*.json', []),
                                   ('verdicts_dm.py', 'dart_mutant.json', [package]),
                                   ('verdicts_mt.py', 'mutation_test-clean/*junit.xml', [package])):
        for report in sorted(bench.out.glob(pattern)):
            print(f'== {script} {report.name}', flush=True)
            result = subprocess.run([sys.executable, HERE / script, report, ours, *extra], capture_output=True, text=True)
            print('\n'.join(line[:700] for line in (result.stdout + result.stderr).splitlines()[:70]), flush=True)


def main():
    name, out, *steps = sys.argv[1:]
    bench = Bench(name, out)
    bench.prepare()
    for step in steps:
        kind, *options = step.split(':')
        if kind == 'coverage':
            coverage(bench, int(options[0]), *options[1:])
        elif kind == 'mutant-dry':
            mutant_dry(bench)
        elif kind == 'mutant':
            mutant(bench, *options)
        elif kind == 'ours':
            ours(bench, *options)
        elif kind == 'ours-all':
            ours_all(bench, *options)
        elif kind == 'dm':
            dart_mutant(bench, *options)
        elif kind == 'mt-dry':
            mutation_test(bench, True)
        elif kind == 'mt':
            mutation_test(bench, False, *options)
        elif kind == 'verdicts':
            verdicts(bench)
        else:
            raise SystemExit(f'unknown step {step}')
    subprocess.run(['du', '-sh', str(bench.out)])


main()
