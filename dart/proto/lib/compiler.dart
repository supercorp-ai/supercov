import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:path/path.dart' as p;

class Diagnostic {
  Diagnostic(this.path, this.line, this.column, this.message);
  final String path;
  final int line;
  final int column;
  final String message;
}

/// Where the tools of the SDK in use are.
class Sdk {
  Sdk._(this.dart, this.flutter);

  /// The Dart SDK directory.
  final String dart;

  /// The Flutter directory, if this SDK is part of one.
  final String? flutter;

  static Sdk find() {
    for (final directory in (Platform.environment['PATH'] ?? '').split(':')) {
      final file = File(p.join(directory, 'dart'));
      if (!file.existsSync()) continue;
      final bin = p.dirname(file.resolveSymbolicLinksSync());
      final inFlutter = p.join(bin, 'cache', 'dart-sdk');
      if (Directory(inFlutter).existsSync()) return Sdk._(inFlutter, p.dirname(bin));
      final sdk = p.dirname(bin);
      final above = p.dirname(p.dirname(p.dirname(sdk)));
      return Sdk._(sdk, File(p.join(above, 'bin', 'flutter')).existsSync() ? above : null);
    }
    throw StateError('No dart on PATH');
  }

  String get engine => p.join(flutter!, 'bin/cache/artifacts/engine/linux-x64');
}

/// The compiler `dart test` and `flutter test` use, kept running so that only
/// changed libraries are compiled again.
class Compiler {
  Compiler._(this._process, this._directory) {
    _process.stdout.transform(utf8.decoder).transform(const LineSplitter()).listen(_line);
    _process.stderr.transform(utf8.decoder).listen(stderr.write);
  }

  final Process _process;
  final String _directory;
  String? _key;
  final _messages = <String>[];
  Completer<(String?, int)>? _result;
  var _count = 0;

  static Future<Compiler> start(
      {required Sdk sdk,
      required bool flutter,
      required String packages,
      required String output,
      required String directory,
      String? from}) async {
    final patched = flutter ? p.join(sdk.flutter!, 'bin/cache/artifacts/engine/common/flutter_patched_sdk') : null;
    final process = await Process.start(
        p.join(sdk.dart, 'bin', 'dartaotruntime'),
        [
          flutter
              ? p.join(sdk.engine, 'frontend_server_aot.dart.snapshot')
              : p.join(sdk.dart, 'bin/snapshots/frontend_server_aot.dart.snapshot'),
          '--sdk-root',
          '${patched ?? sdk.dart}/',
          if (flutter) ...[
            '--target=flutter',
            '-Ddart.vm.profile=false',
            '-Ddart.vm.product=false',
            '--enable-asserts',
            '--track-creation-locations',
          ] else ...[
            '--target=vm',
            '--platform=lib/_internal/vm_platform_strong.dill',
          ],
          '--incremental',
          '--no-print-incremental-dependencies',
          '--packages=$packages',
          '--output-dill',
          output,
          if (from != null) ...['--initialize-from-dill', from],
          '--verbosity=error',
        ],
        workingDirectory: directory);
    return Compiler._(process, directory);
  }

  void _line(String line) {
    final key = _key;
    if (key == null) {
      if (line.startsWith('result ')) _key = line.substring(7);
    } else if (line == key) {
      // The end of the messages.
    } else if (line.startsWith('$key ')) {
      final space = line.lastIndexOf(' ');
      _key = null;
      _result!.complete((line.substring(key.length + 1, space), int.parse(line.substring(space + 1))));
    } else {
      _messages.add(line);
    }
  }

  static final _error = RegExp(r'^(.+?):(\d+):(\d+): Error: (.*)$');

  /// Compiles the whole program that starts at [entry]. After the first time,
  /// only what [changed] touches is compiled again.
  Future<(String?, List<Diagnostic>)> compile(String entry, [Iterable<String> changed = const []]) async {
    _messages.clear();
    final result = _result = Completer<(String?, int)>();
    final uri = p.toUri(entry);
    if (_count++ == 0) {
      _process.stdin.writeln('compile $uri');
    } else {
      _process.stdin.writeln('recompile $uri next$_count');
      changed.map(p.toUri).forEach(_process.stdin.writeln);
      _process.stdin.writeln('next$_count');
    }
    final (output, errors) = await result.future;
    // Accept and start over, so that the next output is a whole program.
    _process.stdin
      ..writeln('accept')
      ..writeln('reset');
    final found = [
      for (final message in _messages)
        if (_error.firstMatch(message) case final match?)
          Diagnostic(p.normalize(p.join(_directory, match[1]!.startsWith('file:') ? p.fromUri(match[1]!) : match[1]!)),
              int.parse(match[2]!), int.parse(match[3]!), match[4]!),
    ];
    if (errors > 0 && found.isEmpty) {
      throw StateError('The compiler failed:\n${_messages.take(40).join('\n')}');
    }
    return (output, found);
  }

  void stop() {
    _process.stdin.writeln('quit');
    _process.kill();
  }
}
