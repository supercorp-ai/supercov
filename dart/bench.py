"""Every tool on one project and one machine: usage bench.py <project> <out> <step>...

Steps: coverage:<rounds>                      plain, --coverage, branch coverage and the prototype
       mutant-dry   mt-dry                    mutants each would make
       ours|mutant|dm|mt:<seconds>[:<files>]  mutation runs from a clean checkout, then
                                              after an edit on the edited file alone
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


def coverage(bench, rounds):
    kinds = ['plain', 'coverage', 'branch', 'ours']
    tool = prototype(bench)
    for number in range(1, rounds + 1):
        # Each kind stands at each place once in four rounds.
        turn = (number - 1) % len(kinds)
        for kind in kinds[turn:] + kinds[:turn]:
            root, package = bench.checkout(f'{kind}-{number}')
            ours = [tool, 'coverage', '--out', bench.out / 'ours', '--', *bench.test_command('plain')]
            command = ours if kind == 'ours' else bench.test_command(kind)
            bench.run(f'{kind}/clean/{number}', command, package)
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


def ours(bench, seconds, files=''):
    """The prototype's mutation testing, then again on one edited file."""
    tool = prototype(bench)
    root, package = bench.checkout('ours')
    scope = ['--files', files] if files else []
    command = bench.test_command('plain')
    bench.run('ours/mutate/clean', [tool, 'mutate', '--out', bench.out / 'ours-mutate', *scope, '--', *command],
              package, timeout=int(seconds), tail=25)
    bench.edit(package, 1)
    bench.run('ours/mutate/edit', [tool, 'mutate', '--out', bench.out / 'ours-mutate-edit',
                                   '--files', bench.project['edit'], '--', *command],
              package, timeout=int(seconds), tail=12)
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
    bench.edit(package, 1)
    bench.run('mutant/edit', ['mutant', 'run', '--files', bench.project['edit'], '--report-dir', bench.out / 'mutant-edit'],
              package, timeout=int(seconds), tail=12)
    bench.discard(root)


def dart_mutant(bench, seconds, files):
    """t09tanaka's dart_mutant, with a plan that gives every file all the tests."""
    activate(bench, 'dart_mutant')
    root, package = bench.checkout('dart_mutant')
    tests = sorted(str(path.relative_to(package)) for path in (package / 'test').rglob('*_test.dart'))
    names = files.split(',')
    plan = bench.out / 'dart_mutant-plan.json'
    plan.write_text(json.dumps({'version': 1, 'targets': [{'file': name, 'tests': tests} for name in names]}))
    bench.run('dart_mutant/clean', ['dart_mutant', 'run', '--plan', plan, '--jobs', '4',
                                    '--report', bench.out / 'dart_mutant.json'], package,
              timeout=int(seconds), tail=40)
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
    names = [name for name in files.split(',') if name] or lib_files(package)
    config = mutation_test_config(bench, names)
    # Rules given with --rules replace the builtin ones, so the config goes in as an input file.
    command = ['dart', 'pub', 'global', 'run', 'mutation_test', *(['--dry'] if dry else []),
               '-o', bench.out / 'mutation_test', '-f', 'all', config]
    bench.run('mutation_test/' + ('dry' if dry else 'clean'), command, package, timeout=int(seconds), tail=30)
    bench.discard(root)


def main():
    name, out, *steps = sys.argv[1:]
    bench = Bench(name, out)
    bench.prepare()
    for step in steps:
        kind, *options = step.split(':')
        if kind == 'coverage':
            coverage(bench, int(options[0]))
        elif kind == 'mutant-dry':
            mutant_dry(bench)
        elif kind == 'mutant':
            mutant(bench, *options)
        elif kind == 'ours':
            ours(bench, *options)
        elif kind == 'dm':
            dart_mutant(bench, *options)
        elif kind == 'mt-dry':
            mutation_test(bench, True)
        elif kind == 'mt':
            mutation_test(bench, False, *options)
        else:
            raise SystemExit(f'unknown step {step}')
    subprocess.run(['du', '-sh', str(bench.out)])


main()
