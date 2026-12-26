import 'dart:convert';
import 'dart:io';

import 'package:path/path.dart' as p;
import 'package:supercov_dart/coverage.dart';
import 'package:supercov_dart/workspace.dart';

/// supercov_dart coverage [--out dir] [-- test command]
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
  if (command.isEmpty) {
    final pubspec = File(p.join(workspace.package, 'pubspec.yaml')).readAsStringSync();
    command = RegExp(r'^\s+sdk:\s*flutter\s*$', multiLine: true).hasMatch(pubspec)
        ? ['flutter', 'test', '--no-pub']
        : ['dart', 'test'];
  }
  switch (options.firstOrNull) {
    case 'coverage':
      final coverage = Coverage(workspace)..prepare();
      phases.done('rewrite');
      final code = await coverage.run(command);
      phases.done('tests');
      final totals = coverage.report(out);
      phases.done('report');
      stdout
        ..writeln('supercov: ${jsonEncode(totals)}')
        ..writeln('supercov: $phases');
      exit(code);
    default:
      stderr.writeln('usage: supercov_dart coverage [--out dir] [-- test command]');
      exit(64);
  }
}
