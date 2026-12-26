import 'dart:convert';
import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:supercov_dart/compiler.dart';
import 'package:supercov_dart/coverage.dart';
import 'package:supercov_dart/evidence.dart';
import 'package:supercov_dart/instrument.dart';
import 'package:supercov_dart/mutate.dart';
import 'package:supercov_dart/workspace.dart';

/// supercov_dart coverage [--out dir] [--per-test] [-- test command]
/// supercov_dart mutate [--files a,b] [--out dir] [--processes n] [--width n] [-- test command]
Future<void> main(List<String> arguments) async {
  final phases = Phases();
  final split = arguments.indexOf('--');
  final options = split < 0 ? arguments : arguments.sublist(0, split);
  var command = split < 0 ? const <String>[] : arguments.sublist(split + 1);
  String? option(String name) {
    final at = options.indexOf(name);
    return at < 0 ? null : options[at + 1];
  }

  final workspace = Workspace.open(Directory.current.path);
  final out = p.absolute(option('--out') ?? p.join(workspace.state, 'report'));
  final pubspec = File(p.join(workspace.package, 'pubspec.yaml')).readAsStringSync();
  final flutter = RegExp(r'^\s+sdk:\s*flutter\s*$', multiLine: true).hasMatch(pubspec);
  final l10n = File(p.join(workspace.package, 'l10n.yaml'));
  if (l10n.existsSync()) {
    localizations = RegExp(r'^output-dir:\s*(\S+)', multiLine: true).firstMatch(l10n.readAsStringSync())?[1];
  }
  if (command.isEmpty) command = flutter ? ['flutter', 'test', '--no-pub'] : ['dart', 'test'];
  switch (options.firstOrNull) {
    case 'coverage':
      final coverage = Coverage(workspace)..prepare();
      phases.done('rewrite');
      final code = await coverage.run(command);
      phases.done('tests');
      final totals = coverage.report(out, perTest: options.contains('--per-test'));
      phases.done('report');
      stdout
        ..writeln('supercov: ${jsonEncode(totals)}')
        ..writeln('supercov: $phases');
      exit(code);
    case 'mutate':
      final sdk = Sdk.find();
      final total = Stopwatch()..start();
      final mutation = Mutation(workspace, sdk, flutter: flutter, log: stdout.writeln);
      final coverage = Coverage(workspace)..prepare();
      phases.done('rewrite');
      final discovery = Stopwatch()..start();
      final found = mutation.discover(option('--files')?.split(',').toSet()).then((_) => discovery.stop());
      final code = await coverage.run(command);
      phases.done('tests');
      if (code != 0) {
        stderr.writeln('supercov: the tests fail without a mutant');
        exit(1);
      }
      await found;
      phases.done('wait for mutants');
      coverage.report(out);
      await mutation.judge(Evidence.read(workspace.evidence), coverage,
          from: savedBuild(workspace.packageCopy, flutter: flutter),
          processes: int.parse(option('--processes') ?? (flutter ? '${Platform.numberOfProcessors}' : '1')),
          width: int.parse(option('--width') ?? (flutter ? '1' : '${Platform.numberOfProcessors}')));
      phases.done('judge');
      File(p.join(out, 'mutants.json')).writeAsStringSync(jsonEncode({
        'summary': mutation.summary,
        'seconds': total.elapsedMilliseconds / 1000,
        'phases': phases.times,
        'discovery': discovery.elapsedMilliseconds,
        'counts': mutation.counts,
        'mutants': mutation.all,
      }));
      stdout
        ..writeln('supercov: ${jsonEncode(mutation.summary)} in ${total.elapsedMilliseconds} ms')
        ..writeln('supercov: $phases; discovery ${discovery.elapsedMilliseconds} ms')
        ..writeln('supercov: ${jsonEncode(mutation.counts)}');
      exit(0);
    default:
      stderr.writeln('usage: supercov_dart coverage [--out dir] [-- test command]');
      exit(64);
  }
}

/// The build the test command left behind, which holds everything the tests
/// import already compiled.
String? savedBuild(String package, {required bool flutter}) {
  final directory = Directory(flutter ? p.join(package, 'build', 'test_cache') : p.join(package, '.dart_tool', 'test'));
  if (!directory.existsSync()) return null;
  File? newest;
  for (final file in directory.listSync(recursive: true).whereType<File>()) {
    final name = p.basename(file.path);
    if (!(flutter ? name.contains('.dill') : name.startsWith('incremental_kernel'))) continue;
    if (newest == null || file.lastModifiedSync().isAfter(newest.lastModifiedSync())) newest = file;
  }
  return newest?.path;
}
