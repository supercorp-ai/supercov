"""Shared pieces of the Dart and Flutter trial: projects, clones, timed runs."""

import json
import os
import resource
import shutil
import signal
import subprocess
import time
from pathlib import Path

WORK = Path(os.environ.get('WORK', '/tmp/dart-trial')).resolve()

PROJECTS = {
    'bloc': {
        'repo': 'https://github.com/felangel/bloc.git',
        'commit': '57a02264a155b6146deffbce7c0f19a4d8b2bbb5',
        'package': 'packages/bloc',
        'flutter': False,
        'edit': 'lib/src/bloc.dart',
    },
    'flutter_bloc': {
        'repo': 'https://github.com/felangel/bloc.git',
        'commit': '57a02264a155b6146deffbce7c0f19a4d8b2bbb5',
        'package': 'packages/flutter_bloc',
        'flutter': True,
        'edit': 'lib/src/bloc_builder.dart',
    },
    'dio': {
        'repo': 'https://github.com/cfug/dio.git',
        'commit': 'c81f91ead04c9f8e3c2f1fefa96f32140e3d9aec',
        'package': 'dio',
        'flutter': False,
        'edit': 'lib/src/options.dart',
        'args': ['--preset=default,stable'],
    },
    'shelf': {
        'repo': 'https://github.com/dart-lang/shelf.git',
        'commit': 'ec6c15dcad7bedbde00d6c356bded07608834bd6',
        'package': 'pkgs/shelf',
        'flutter': False,
        'edit': 'lib/src/request.dart',
    },
    'fl_chart': {
        'repo': 'https://github.com/imaNNeo/fl_chart.git',
        'commit': '709fe5789f859680098764fd124abe41b06b3673',
        'package': '.',
        'flutter': True,
        'edit': 'lib/src/chart/line_chart/line_chart_painter.dart',
    },
    # A real app with generated code of every kind; not one of the five.
    'wger': {
        'repo': 'https://github.com/wger-project/flutter.git',
        'commit': '0c0ff53de0c8ad03f8ed72a1bb325033779e7c4f',
        'package': '.',
        'flutter': True,
        'edit': 'lib/core/date.dart',
        'apt': 'libsqlite3-dev',
        'env': {'TZ': 'Europe/Berlin'},
    },
}


class Bench:
    def __init__(self, name, out):
        self.name = name
        self.project = PROJECTS[name]
        self.out = Path(out).resolve()
        (self.out / 'logs').mkdir(parents=True, exist_ok=True)
        WORK.mkdir(parents=True, exist_ok=True)
        self.source = WORK / 'source'
        machine = {
            'cpus': os.cpu_count(),
            'model': next((line.split(':')[1].strip() for line in open('/proc/cpuinfo')
                           if line.startswith('model name')), '?'),
        }
        self.note('machine', **machine)

    def note(self, label, **values):
        row = {'label': label, **values}
        with open(self.out / 'times.jsonl', 'a') as rows:
            rows.write(json.dumps(row) + '\n')
        print(json.dumps(row), flush=True)

    def run(self, label, command, cwd, timeout=1800, env=None, tail=0):
        """Runs one command, writes its output to a log and its time to the table."""
        log_path = self.out / 'logs' / (label.replace('/', '-').replace(' ', '-') + '.log')
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        start = time.monotonic()
        with open(log_path, 'ab') as log:
            process = subprocess.Popen(
                [str(part) for part in command], cwd=cwd, stdout=log, stderr=subprocess.STDOUT,
                env={**os.environ, **(env or {})}, start_new_session=True)
            try:
                code = process.wait(timeout)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
                code = 'timeout'
        seconds = time.monotonic() - start
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        cpu = after.ru_utime - before.ru_utime + after.ru_stime - before.ru_stime
        text = log_path.read_text(errors='replace').replace('\r', '\n').splitlines()
        last = next((line.strip()[:160] for line in reversed(text) if line.strip()), '')
        self.note(label, seconds=round(seconds, 2), cpu=round(cpu, 2), code=code, last=last)
        if tail or code not in (0,):
            print('\n'.join(text[-(tail or 25):]), flush=True)
        return code, seconds

    def prepare(self):
        """One resolved checkout; every tool works in a copy of it."""
        project = self.project
        if self.source.exists():
            return
        self.source.mkdir(parents=True)
        git = ['git', '-c', 'advice.detachedHead=false']
        subprocess.run([*git, 'init', '-q', '.'], cwd=self.source, check=True)
        subprocess.run([*git, 'fetch', '-q', '--depth', '1', project['repo'], project['commit']],
                       cwd=self.source, check=True)
        subprocess.run([*git, 'checkout', '-q', 'FETCH_HEAD'], cwd=self.source, check=True)
        if self.name == 'dio':
            self.prepare_dio()
        if 'apt' in project:
            subprocess.run(['sudo', 'apt-get', 'install', '-y', '-qq', '--no-install-recommends', project['apt']],
                           check=True, stdout=subprocess.DEVNULL)
        os.environ.update(project.get('env', {}))
        tool = 'flutter' if project['flutter'] or 'bloc' in self.name else 'dart'
        self.run('pub-get', [tool, 'pub', 'get'], self.source / project['package'])
        subprocess.run(['git', 'add', '-A'], cwd=self.source, check=True)
        subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '-qm', 'setup',
                        '--allow-empty'], cwd=self.source, check=True)

    def prepare_dio(self):
        """What melos and the project's own workflow do before its tests."""
        (self.source / 'dio' / 'pubspec_overrides.yaml').write_text(
            'dependency_overrides:\n'
            '  dio_test:\n    path: ../dio_test\n'
            '  dio_web_adapter:\n    path: ../plugins/web_adapter\n')
        (self.source / 'dio_test' / 'lib' / 'src' / 'httpbun.dart').write_text(
            "const httpbunBaseUrl = 'http://httpbun.local';\n")
        subprocess.run(['docker', 'run', '--name', 'httpbun', '--detach', '--pull', 'always',
                        'sharat87/httpbun'], check=True, stdout=subprocess.DEVNULL)
        address = subprocess.run(
            ['docker', 'inspect', '--format', '{{.NetworkSettings.Networks.bridge.IPAddress}}', 'httpbun'],
            check=True, capture_output=True, text=True).stdout.strip()
        subprocess.run(['sudo', 'tee', '--append', '/etc/hosts'], input=f'{address} httpbun.local\n',
                       text=True, check=True, stdout=subprocess.DEVNULL)
        time.sleep(1)
        self.run('httpbun', ['curl', '-q', '--fail', '-sS', 'http://httpbun.local/any'], self.source)

    def checkout(self, label):
        """A fresh copy of the resolved checkout, as after a clone and pub get."""
        root = WORK / label
        if root.exists():
            shutil.rmtree(root)
        subprocess.run(['cp', '-a', str(self.source), str(root)], check=True)
        return root, root / self.project['package']

    def discard(self, root):
        assert root.parent == WORK and root != self.source
        shutil.rmtree(root)

    def edit(self, package, number, name=None):
        with open(package / (name or self.project['edit']), 'a') as file:
            file.write(f'\n// edit {number}\n')

    def test_command(self, kind='plain'):
        project = self.project
        if project['flutter']:
            command = ['flutter', 'test', '--no-pub']
            extra = {'plain': [], 'coverage': ['--coverage'],
                     'branch': ['--coverage', '--branch-coverage']}
        else:
            command = ['dart', 'test']
            extra = {'plain': [], 'coverage': ['--coverage-path=coverage/lcov.info'],
                     'branch': ['--coverage-path=coverage/lcov.info', '--branch-coverage']}
        return [*command, *extra[kind], *project.get('args', [])]
