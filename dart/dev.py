"""Builds the prototype and tries it. usage: dev.py <name> <out> <step>...

Steps: fixture   cov:<project>   mut:<project>[:<files,>[:<options,>]]
"""

import json
import os
import shutil
import signal
import subprocess
import sys
from pathlib import Path

import common
from common import WORK, Bench

HERE = Path(__file__).resolve().parent
TOOL = WORK / 'supercov_dart'


def build(out):
    """Compiles the prototype to a native program, as a released tool would be."""
    WORK.mkdir(parents=True, exist_ok=True)
    proto = WORK / 'proto'
    shutil.copytree(HERE / 'proto', proto, dirs_exist_ok=True)
    subprocess.run(['dart', 'pub', 'get'], cwd=proto, check=True, stdout=subprocess.DEVNULL)
    analysis = subprocess.run(['dart', 'analyze', '--no-fatal-warnings'], cwd=proto, capture_output=True, text=True)
    if analysis.returncode:
        print(analysis.stdout[-6000:], flush=True)
        raise SystemExit('the prototype does not compile')
    subprocess.run(['dart', 'compile', 'exe', 'bin/supercov_dart.dart', '-o', TOOL], cwd=proto, check=True)


def limited(args, seconds, **options):
    """Runs a command in a group of its own and ends all of it after a limit."""
    process = subprocess.Popen([str(a) for a in args], start_new_session=True, **options)
    try:
        return process.wait(seconds)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        return f'stopped after {seconds} s'


def show(path, lines=60):
    text = Path(path).read_text(errors='replace').replace('\r', '\n').splitlines()
    print('\n'.join(text[-lines:]), flush=True)


def try_package(name, package, out, command, vm_command, env=None):
    """Runs the VM's coverage and the prototype's on one package and compares."""
    (out / 'logs').mkdir(parents=True, exist_ok=True)
    env = {**os.environ, **(env or {})}

    def run(label, args):
        with open(out / 'logs' / f'{name}-{label}.log', 'w') as log:
            code = limited(args, 240, cwd=package, stdout=log, stderr=subprocess.STDOUT, env=env)
        print(f'== {name} {label}: exit {code}', flush=True)
        return code

    run('vm', vm_command)
    lcov = package / 'coverage' / 'lcov.info'
    if lcov.exists():
        shutil.copy(lcov, out / f'{name}-vm.info')
    else:
        show(out / 'logs' / f'{name}-vm.log')
    report = out / f'{name}-report'
    code = run('ours', [TOOL, 'coverage', '--out', report, *(['--per-test'] if name == 'fixture' else []), '--', *command])
    show(out / 'logs' / f'{name}-ours.log', 90 if code else 8)
    if (report / 'lcov.info').exists() and lcov.exists():
        subprocess.run([sys.executable, HERE / 'compare.py', out / f'{name}-vm.info', report / 'lcov.info', package,
                        out / f'{name}-compare.json', report / 'report.json'])
    copy = next(iter(Path('/tmp/supercov-dart').glob(f'*/*')), None)
    return copy


def mutate(name, package, out, command, options=()):
    """Runs the prototype's mutation testing from nothing and again from its kept copy."""
    (out / 'logs').mkdir(parents=True, exist_ok=True)
    log = out / 'logs' / f'{name}-mutate.log'
    with open(log, 'w') as file:
        code = limited([TOOL, 'mutate', '--out', out / f'{name}-mutate', *options, '--', *command], 240,
                       cwd=package, stdout=file, stderr=subprocess.STDOUT)
    print(f'== {name} mutate: exit {code}', flush=True)
    show(log, 70 if code else 5)


def main():
    _, out, *steps = sys.argv[1:]
    out = Path(out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    build(out)
    for step in steps:
        kind, *options = step.split(':')
        if kind == 'fixture':
            package = WORK / 'fixture'
            shutil.copytree(HERE / 'fixture', package, dirs_exist_ok=True)
            subprocess.run(['dart', 'pub', 'get'], cwd=package, check=True, stdout=subprocess.DEVNULL)
            try_package('fixture', package, out, ['dart', 'test'], ['dart', 'test', '--coverage-path=coverage/lcov.info', '--branch-coverage'])
            subprocess.run([sys.executable, HERE / 'credit.py', out / 'fixture-report' / 'report.json', package, '17'])
            mutate('fixture', package, out, ['dart', 'test'])
        elif kind in ('cov', 'mut'):
            name = options[0]
            common.WORK = WORK / name
            bench = Bench(name, out / name)
            bench.source = WORK / name / 'source'
            bench.prepare()
            package = bench.source / bench.project['package']
            if kind == 'mut':
                extra = ['--files', options[1]] if options[1:] and options[1] else []
                extra += options[2].split(',') if options[2:] else []
                mutate(name, package, out, bench.test_command('plain'), extra)
                continue
            try_package(name, package, out, bench.test_command('plain'), bench.test_command('branch'))
        else:
            raise SystemExit(f'unknown step {step}')
    copies = Path('/tmp/supercov-dart')
    if copies.exists():
        for file in list(copies.rglob('*.supercov/manifest.json'))[:5]:
            print(file)
        for copy in copies.glob('fixture-*/fixture/lib'):
            shutil.copytree(copy, out / 'fixture-rewritten', dirs_exist_ok=True)
        for copy in copies.glob('*/*.supercov/mutants/lib'):
            shutil.copytree(copy, out / 'mutant-build' / copy.parts[-3], dirs_exist_ok=True)


main()
