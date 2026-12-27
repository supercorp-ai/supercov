#!/usr/bin/env node
// Gate for the pub.dev package (packaging/pub): a project depends on it,
// `dart run supercov` finds, keeps and runs the binary of its version, and
// pub.dev would take it.
//
//   node scripts/pub-package.mjs
import assert from 'node:assert/strict';
import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { launcherGate, must, repository, run, windows } from './launcher-gate.mjs';

const dart = process.env.SUPERCOV_DART ?? 'dart';
const read = (path) => readFileSync(resolve(repository, path), 'utf8');

await launcherGate('pub', async ({ temporary, origin, answer, fetches, runs, fails }) => {
  // pub.dev asks for the licence in the package itself.
  assert.equal(read('packaging/pub/LICENSE'), read('LICENSE'));

  // The package as the release of 9.9.9 has it.
  const source = resolve(temporary, 'source');
  cpSync(resolve(repository, 'packaging/pub'), source, { recursive: true, filter: (path) => !/[\\/]\.dart_tool$/u.test(path) });
  const { version } = JSON.parse(read('package.json'));
  for (const file of ['pubspec.yaml', 'CHANGELOG.md', 'lib/src/version.dart']) {
    const text = read(`packaging/pub/${file}`);
    assert.equal(text.split(`"${version}"`).length, 2, `${file} names ${version} once`);
    writeFileSync(resolve(source, file), text.replace(`"${version}"`, '"9.9.9"'));
  }
  const pub = { PUB_CACHE: resolve(temporary, 'pub-cache') };
  must(dart, ['pub', 'get', '--offline'], source, pub);
  must(dart, ['analyze', '--fatal-infos'], source, pub);
  must(dart, ['format', '--output=none', '--set-exit-if-changed', '.'], source, pub);
  must(dart, ['pub', 'publish', '--dry-run'], source, pub);

  const project = resolve(temporary, 'project');
  mkdirSync(resolve(project, 'bin'), { recursive: true });
  writeFileSync(resolve(project, 'pubspec.yaml'), `name: fixture
environment:
  sdk: ^3.0.0
dev_dependencies:
  supercov:
    path: ../source
`);
  // The same launcher, with the server for GitHub.
  writeFileSync(resolve(project, 'bin/launch.dart'), `import 'dart:io';
import 'package:supercov/src/launcher.dart';

Future<void> main(List<String> arguments) async {
  final launcher = Launcher('9.9.9', downloads: '\${arguments.first}/downloads', waits: const [0.01, 0.02]);
  exit(await launcher.run(arguments.sublist(1)));
}
`);
  must(dart, ['pub', 'get', '--offline'], project, pub);
  const launched = (args, environment) => run(dart, ['bin/launch.dart', origin, ...args], project, { ...pub, ...environment });
  const { environment } = await fetches(launched);
  await fails(launched, [[() => 404, /^supercov: 9\.9\.9 has no archive for \S+$/u]]);

  // The first `dart run` builds the program, and says so.
  const own = (args, environment) => run(dart, ['run', 'supercov', ...args], project, { ...pub, ...environment });
  assert.equal((await own(['--version'], environment)).status, 0);
  await runs(own, environment, 'dart run supercov');

  // One activated for the user from a registry has a name of its own. The
  // server stands in for pub.dev here.
  const archive = resolve(temporary, 'hosted.tar.gz');
  must('tar', ['-czf', archive, '-C', source, 'pubspec.yaml', 'LICENSE', 'README.md', 'CHANGELOG.md', 'bin', 'lib'], temporary);
  const released = { version: '9.9.9', archive_url: `${origin}/hosted`, pubspec: { name: 'supercov', version: '9.9.9', environment: { sdk: '^3.0.0' }, executables: { supercov: null } } };
  answer((path) => (path === '/hosted' ? { file: archive } : path.includes('advisories') ? 404 : { name: 'supercov', latest: released, versions: [released] }));
  const hosted = { ...pub, PUB_HOSTED_URL: origin };
  const activated = await run(dart, ['pub', 'global', 'activate', 'supercov', '9.9.9'], temporary, hosted);
  assert.equal(activated.status, 0, activated.stdout + activated.stderr);
  const program = resolve(pub.PUB_CACHE, 'bin', windows ? 'supercov.bat' : 'supercov');
  const [command, ...first] = windows ? [process.env.ComSpec ?? 'cmd.exe', '/d', '/c', program] : [program];
  await runs((args, environment) => run(command, [...first, ...args], project, { ...hosted, ...environment }), environment, 'supercov');

  console.log('[pub-package] a project takes the package, and dart run supercov runs the binary of its version');
});
