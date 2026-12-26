import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:analyzer/dart/analysis/analysis_context_collection.dart';
import 'package:analyzer/dart/analysis/results.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/file_system/physical_file_system.dart';
import 'package:path/path.dart' as p;

import 'compiler.dart';
import 'coverage.dart';
import 'evidence.dart';
import 'instrument.dart';
import 'mutants.dart';
import 'runner_source.dart';
import 'runners.dart';
import 'workspace.dart';

/// The tests of one file as the runner numbers them.
class _TestFile {
  _TestFile(this.path, this.names);
  final String path;

  /// The names of the tests that ran under the user's command.
  final List<String> names;
  final numbers = <int>[];
  final micros = <int, int>{};
  int whole = 0;
  int loops = 0;

  /// The longest silence with no timer due, in tenths of a second.
  int quiet = 0;
}

/// Lets only so many through at a time.
class _Gate {
  _Gate(this.free);
  int free;
  final _waiting = <Completer<void>>[];

  Future<void> enter() async {
    if (free > 0) {
      free--;
    } else {
      final turn = Completer<void>();
      _waiting.add(turn);
      await turn.future;
    }
  }

  void leave() => _waiting.isEmpty ? free++ : _waiting.removeAt(0).complete();
}

class Mutation {
  Mutation(this.workspace, this.sdk, {required this.flutter, required this.log});

  final Workspace workspace;
  final Sdk sdk;
  final bool flutter;
  final void Function(String) log;

  late final root = p.join(workspace.state, 'mutants');
  late final _config = p.join(root, 'package_config.json');
  final files = <String, MutantFile>{};
  final _built = <String, Built>{};
  final _sources = <String, String>{};
  final all = <Mutant>[];
  final counts = <String, Object?>{};

  /// Finds the mutants in [only], or in every file, and writes the build.
  Future<void> discover(Set<String>? only) async {
    final lib = p.join(workspace.package, 'lib');
    final collection = AnalysisContextCollection(
        includedPaths: [lib], sdkPath: sdk.dart, resourceProvider: PhysicalResourceProvider.INSTANCE);
    final names = [
      for (final file in Directory(lib).listSync(recursive: true).whereType<File>())
        if (file.path.endsWith('.dart')) p.relative(file.path, from: workspace.package),
    ]..sort();
    for (final name in names) {
      final path = p.join(workspace.package, name);
      final source = File(path).readAsStringSync();
      _sources[name] = source;
      if (isGenerated(name, source)) continue;
      final result = await collection.contextFor(path).currentSession.getResolvedUnit(path);
      if (result is! ResolvedUnitResult) continue;
      final file = MutantFile(name, source, importOffset(result.unit), part: isPart(result.unit));
      result.unit.accept(Finder(result, file));
      if (only != null && !only.contains(name)) file.mutants.clear();
      for (final mutant in file.mutants) {
        mutant.id = all.length + 1;
        all.add(mutant);
      }
      files[name] = file;
    }
    final runtime = p.join(root, 'runtime.dart');
    File(runtime)
      ..createSync(recursive: true)
      ..writeAsStringSync(mutantRuntime);
    for (final name in _sources.keys) {
      _write(name);
    }
    _writeConfig();
  }

  String get _runtime => p.toUri(p.join(root, 'runtime.dart')).toString();

  void _write(String name, {Mutant? own}) {
    final file = files[name];
    var text = _sources[name]!;
    if (file != null) {
      final built = build(file, _runtime, own: own);
      if (own == null) _built[name] = built;
      text = built.text;
    }
    final target = File(p.join(root, name));
    if (target.existsSync() && target.readAsStringSync() == text) return;
    target
      ..createSync(recursive: true)
      ..writeAsStringSync(text);
  }

  /// The project's own package configuration, with the package under test
  /// taken from the mutant build and its tests from the copy.
  void _writeConfig() {
    final json = jsonDecode(File(workspace.configPath).readAsStringSync()) as Map<String, Object?>;
    final from = p.dirname(workspace.configPath);
    final packages = (json['packages'] as List).cast<Map<String, Object?>>();
    Map<String, Object?>? tests;
    for (final package in packages) {
      final uri = Uri.parse(package['rootUri'] as String);
      if (uri.hasScheme) continue;
      final path = p.normalize(p.join(from, p.fromUri(uri)));
      if (path == workspace.package) {
        package['rootUri'] = '${p.toUri(root)}/';
        tests = {...package, 'name': '_supercov_tests', 'rootUri': '${p.toUri(workspace.packageCopy)}/'};
      } else {
        final copied = path == workspace.root || p.isWithin(workspace.root, path)
            ? p.normalize(p.join(workspace.copy, p.relative(path, from: workspace.root)))
            : path;
        package['rootUri'] = '${p.toUri(copied)}/';
      }
    }
    packages.add(tests!);
    File(_config).writeAsStringSync(jsonEncode(json));
  }

  late final Compiler _compiler;
  final _output = <String, String>{};

  String _package() {
    final json = jsonDecode(File(_config).readAsStringSync()) as Map<String, Object?>;
    return (json['packages'] as List)
        .cast<Map<String, Object?>>()
        .firstWhere((package) => package['rootUri'] == '${p.toUri(root)}/')['name'] as String;
  }

  /// Moves the mutants behind [errors] to a place where they may compile.
  Set<String> _settle(List<Diagnostic> errors) {
    final touched = <String>{};
    final alone = <Mutant>{};
    void move(Mutant mutant) {
      mutant.place = switch (mutant.place) {
        _ when alone.contains(mutant) => Place.own,
        Place.here => mutant.body == null ? Place.own : Place.body,
        _ => Place.nowhere,
      };
      mutant.message = null;
      touched.add(mutant.file);
    }

    final moved = <Mutant>{};
    for (final error in errors) {
      final name = p.relative(error.path, from: root);
      final built = _built[name];
      if (built == null) continue;
      var offset = 0;
      for (var line = 1; line < error.line; line++) {
        offset = built.text.indexOf('\n', offset) + 1;
      }
      offset += error.column - 1;
      Copy? best;
      for (final copy in built.copies) {
        if (copy.start <= offset && offset <= copy.end) {
          if (best == null || copy.end - copy.start < best.end - best.start) best = copy;
        }
      }
      if (best != null) {
        moved.add(all[best.mutant - 1]);
        continue;
      }
      // The code around a switch no longer compiles: what the condition had
      // proved is lost. Give every mutant of the function a body of its own.
      final source = _sources[name]!;
      int lineOf(int offset) => '\n'.allMatches(source.substring(0, offset)).length + 1;
      final at = built.lineAt(offset);
      var found = false;
      for (final mutant in files[name]!.mutants) {
        if (mutant.place != Place.here || mutant.body == null) continue;
        if (lineOf(mutant.body!.$1) <= at && at <= lineOf(mutant.body!.$2)) {
          moved.add(mutant);
          found = true;
        }
      }
      // Still broken with whole bodies: one of them ends differently, such as
      // by leaving a loop that never ended. Each is built by itself.
      if (!found) {
        for (final mutant in files[name]!.mutants) {
          if (mutant.place == Place.body && lineOf(mutant.body!.$1) <= at && at <= lineOf(mutant.body!.$2)) {
            moved.add(mutant);
            alone.add(mutant);
            found = true;
          }
        }
      }
      if (!found) {
        for (final mutant in files[name]!.mutants) {
          if (mutant.line == at && mutant.place != Place.nowhere) moved.add(mutant);
        }
      }
    }
    moved.forEach(move);
    return touched;
  }

  /// Compiles the program that runs [tests] until every mutant that cannot be
  /// built in is out, and one more for each that needs a build of its own.
  Future<void> compile(List<String> tests, {String? from}) async {
    _compiler = await Compiler.start(
        sdk: sdk,
        flutter: flutter,
        packages: _config,
        output: p.join(root, 'program.dill'),
        directory: root,
        from: from);
    String? config(String test) {
      var directory = p.dirname(test);
      while (true) {
        final file = p.join(directory, 'flutter_test_config.dart');
        if (File(file).existsSync()) return file;
        if (p.equals(directory, workspace.packageCopy) || p.dirname(directory) == directory) return null;
        directory = p.dirname(directory);
      }
    }

    final paths = [for (final test in tests) p.join(workspace.packageCopy, test)];
    final runner = p.join(root, 'runner.dart');
    File(runner).writeAsStringSync(runnerSource(
      flutter: flutter,
      runtime: _runtime,
      recorder: p.toUri(p.join(workspace.state, 'runtime.dart')).toString(),
      tests: [for (final path in paths) p.toUri(path).toString()],
      configs: [
        for (final path in paths)
          if (flutter)
            switch (config(path)) { final found? => p.toUri(found).toString(), null => null }
          else
            null
      ],
    ));
    var changed = const <String>[];
    final watch = Stopwatch()..start();
    final compiles = <List<Object?>>[];
    counts['compiles'] = compiles;
    for (var round = 1;; round++) {
      final (output, errors) = await _compiler.compile(runner, changed);
      compiles.add([
        watch.elapsedMilliseconds,
        for (final error in errors.take(8)) '${p.basename(error.path)}:${error.line} ${error.message}',
      ]);
      watch.reset();
      if (errors.isEmpty) {
        _output['main'] = File(output!).copySync(p.join(root, 'main.dill')).path;
        break;
      }
      final touched = _settle(errors);
      if (touched.isEmpty || round > 12) {
        for (final error in errors.take(20)) {
          log('  ${error.path}:${error.line}:${error.column} ${error.message}');
        }
        throw StateError('Cannot build the program: ${errors.first.message}');
      }
      touched.forEach(_write);
      changed = [for (final name in touched) p.join(root, name)];
    }
    String? last;
    for (final mutant in all.where((mutant) => mutant.place == Place.own)) {
      if (last != null && last != mutant.file) _write(last);
      _write(mutant.file, own: mutant);
      final (output, errors) =
          await _compiler.compile(runner, [for (final name in {?last, mutant.file}) p.join(root, name)]);
      last = mutant.file;
      compiles.add([watch.elapsedMilliseconds, 'own ${mutant.file}:${mutant.line}']);
      watch.reset();
      if (errors.isEmpty) {
        _output['${mutant.id}'] = File(output!).copySync(p.join(root, 'own-${mutant.id}.dill')).path;
      } else {
        mutant.place = Place.nowhere;
        mutant.message = errors.first.message;
      }
    }
    if (last != null) _write(last);
    _compiler.stop();
  }

  /// The font configuration `flutter test` gives its own processes.
  late final String _fonts = () {
    final file = File(p.join(root, 'fonts.conf'));
    file.writeAsStringSync('<fontconfig>\n  <dir>${p.normalize(p.join(sdk.engine, '..', '..'))}</dir>\n'
        '  <cachedir>/var/cache/fontconfig</cachedir>\n</fontconfig>\n');
    return file.path;
  }();

  Launch _launch(String program, {int mutant = 0}) => (environment) {
        final assets = p.join(workspace.packageCopy, 'build', 'unit_test_assets');
        return Process.start(
          flutter ? p.join(sdk.engine, 'flutter_tester') : p.join(sdk.dart, 'bin', 'dart'),
          flutter
              ? [
                  '--disable-vm-service',
                  '--icu-data-file-path=${p.join(sdk.engine, 'icudtl.dat')}',
                  '--enable-checked-mode',
                  '--verify-entry-points',
                  '--enable-software-rendering',
                  '--skia-deterministic-rendering',
                  '--non-interactive',
                  '--use-test-fonts',
                  '--disable-asset-fonts',
                  '--packages=$_config',
                  if (Directory(assets).existsSync()) '--flutter-assets-dir=$assets',
                  program,
                ]
              : ['--enable-asserts', '--packages=$_config', program],
          workingDirectory: workspace.packageCopy,
          environment: {
            ...environment,
            if (mutant != 0) 'SUPERCOV_MUTANT': '$mutant',
            if (flutter) ...{
              'FLUTTER_TEST': 'true',
              'APP_NAME': _package(),
              'FONTCONFIG_FILE': _fonts,
              if (Directory(assets).existsSync()) 'UNIT_TEST_ASSETS': assets,
            },
          },
        );
      };

  /// Runs every mutant against the tests that reach it.
  Future<void> judge(Evidence evidence, Coverage coverage,
      {required int processes, required int width, String? from}) async {
    final byFile = <String, List<Scope>>{};
    for (final scope in evidence.scopes) {
      (byFile[scope.file] ??= []).add(scope);
    }
    final tests = <_TestFile>[
      for (final MapEntry(:key, :value) in byFile.entries)
        if (value.any((scope) => scope.kind == 'test'))
          _TestFile(key, [for (final scope in value) if (scope.kind == 'test' && scope.passed) scope.name]),
    ]..sort((a, b) => a.path.compareTo(b.path));
    final phases = Phases();
    await compile([for (final test in tests) test.path], from: from);
    phases.done('compile');
    final runners = await Runners.start(_launch(_output['main']!),
        processes: processes, width: width, most: 64, cores: flutter ? 1 : Platform.numberOfProcessors.toDouble());

    Map<String, Object?> job(int file, int mutant, List<int>? numbers, {List<String>? names}) => {
          'file': file,
          'mutant': mutant,
          'tests': ?numbers,
          'names': ?names,
          'loops': mutant == 0 ? 0x7fffffffffffff : tests[file].loops * 10 + 1000000,
          'wall': mutant == 0 ? 120000 : math.max(5000, tests[file].whole ~/ 1000 * 5 + 5000),
          'patience': mutant == 0 ? 600 : math.max(10, tests[file].quiet * 10),
        };

    // Which files reach a point, and how long their tests that do so take.
    final filesOf = <int, Map<int, int>>{};
    for (final (i, test) in tests.indexed) {
      for (final scope in byFile[test.path]!) {
        for (final point in scope.points) {
          final files = filesOf[point] ??= {};
          files[i] = (files[i] ?? 0) + scope.micros;
        }
      }
    }

    // Every test has to pass here without a mutant. This also numbers the
    // tests, and says which of them reach a point. Null: any of them may.
    final broken = <String>[];
    final reach = [for (final _ in tests) <int, Set<int>?>{}];
    Future<void> prepare(int i) async {
      final test = tests[i];
      final result = await runners.run(job(i, 0, null, names: test.names));
      if (result['outcome'] != 'passed') {
        broken.add('${test.path}: ${result['outcome']} ${result['failed']} ${result['message']}');
      }
      final places = <String, List<int>>{};
      for (final row in ((result['ran'] ?? const []) as List).cast<List>()) {
        final number = row[0] as int;
        if (number < 0) continue;
        test.numbers.add(number);
        test.micros[number] = row[3] as int;
        (places[row[1] as String] ??= []).add(number);
      }
      test.whole = (result['micros'] ?? 0) as int;
      test.loops = (result['loops'] ?? 0) as int;
      test.quiet = (result['quiet'] ?? 0) as int;
      final seen = <String, int>{};
      for (final scope in byFile[test.path]!) {
        int? number;
        if (scope.kind == 'test') {
          final turn = seen[scope.name] = (seen[scope.name] ?? -1) + 1;
          final own = places[scope.name];
          if (own == null) continue;
          number = own[math.min(turn, own.length - 1)];
        }
        for (final point in scope.points) {
          if (number == null) {
            reach[i][point] = null;
          } else if (!reach[i].containsKey(point)) {
            reach[i][point] = {number};
          } else {
            reach[i][point]?.add(number);
          }
        }
      }
    }

    final ready = [for (var i = 0; i < tests.length; i++) prepare(i)];
    unawaited(Future.wait(ready).then((_) {
      phases.done('until all pass without mutants');
      if (broken.isNotEmpty) log('  without a mutant: $broken\n${runners.output}');
    }));

    final valid = <String, Future<bool>>{};
    Future<bool> passes(int file, List<int>? numbers) {
      if (numbers == null) return Future.value(!broken.any((line) => line.startsWith('${tests[file].path}: ')));
      return valid['$file ${numbers.join(',')}'] ??=
          runners.run(job(file, 0, numbers)).then((result) => result['outcome'] == 'passed');
    }

    var unknown = 0, elsewhere = 0, second = 0, confirmed = 0, wrong = 0;
    final processesOfTheirOwn = _Gate(math.max(1, Platform.numberOfProcessors ~/ 2));
    Future<void> decide(Mutant mutant) async {
      final map = coverage.maps[mutant.file]!;
      final points = [for (final point in map.pointsAt(mutant.start)) map.index << 16 | point];
      final cost = <int, int>{};
      if (points.isEmpty) {
        unknown++;
        for (final (i, test) in tests.indexed) {
          cost[i] = byFile[test.path]!.fold(0, (sum, scope) => sum + scope.micros);
        }
      }
      for (final point in points) {
        for (final MapEntry(:key, :value) in (filesOf[point] ?? const <int, int>{}).entries) {
          cost[key] = math.max(cost[key] ?? 0, value);
        }
      }
      if (cost.isEmpty) {
        mutant.status = 'no coverage';
        return;
      }
      var pool = runners;
      var number = mutant.id;
      if (_output['${mutant.id}'] case final program?) {
        await processesOfTheirOwn.enter();
        pool = await Runners.start(_launch(program), processes: 1, width: 1);
      } else if (points.any(evidence.alone.contains)) {
        elsewhere++;
        await processesOfTheirOwn.enter();
        pool = await Runners.start(_launch(_output['main']!, mutant: mutant.id), processes: 1, width: 1);
      }
      var reached = pool != runners;
      Future<bool> kills(int file, List<int>? numbers) async {
        final result = await pool.run(job(file, number, numbers ?? tests[file].numbers));
        mutant.runs++;
        mutant.micros += (result['micros'] ?? 0) as int;
        if (result['reached'] == true) reached = true;
        final outcome = result['outcome'];
        if (outcome == 'passed' || !await passes(file, numbers)) return false;
        mutant.status = outcome == 'failed' ? 'killed' : 'timeout';
        mutant.hung = outcome == 'loop' || outcome == 'failed' ? null : (file, numbers);
        mutant.killer = '${tests[file].path}: ${result['failed'] ?? outcome}';
        final message = '${result['message']}';
        mutant.message = message.length > 300 ? message.substring(0, 300) : message;
        return true;
      }

      /// The tests of [file] that reach the mutant, or null for all of them,
      /// also when the others would add little.
      List<int>? select(int file) {
        final test = tests[file];
        final chosen = <int>{};
        if (points.isEmpty) return null;
        for (final point in points) {
          if (!reach[file].containsKey(point)) continue;
          final numbers = reach[file][point];
          if (numbers == null) return null;
          chosen.addAll(numbers);
        }
        final time = chosen.fold<int>(0, (sum, number) => sum + (test.micros[number] ?? 0));
        if (chosen.length == test.numbers.length || time > test.whole * 0.7) return null;
        return chosen.toList()..sort();
      }

      try {
        final parts = <(int, List<int>)>[];
        for (final file in cost.keys.toList()..sort((a, b) => cost[a]! - cost[b]!)) {
          await ready[file];
          final numbers = select(file);
          if (numbers != null) parts.add((file, numbers));
          if (await kills(file, numbers)) return;
        }
        // A test that does not reach the change can still see what it left
        // behind, so whole files run before a mutant counts as a survivor.
        final whole = await Future.wait([for (final (file, _) in parts) kills(file, null)]);
        if (whole.contains(true)) {
          second++;
        } else {
          mutant.status = reached ? 'survived' : 'no coverage';
        }
      } finally {
        if (pool != runners) {
          await pool.close();
          processesOfTheirOwn.leave();
        }
      }
    }

    final todo = <Mutant>[];
    for (final mutant in all) {
      if (mutant.place == Place.nowhere) {
        mutant.status = 'invalid';
      } else {
        todo.add(mutant);
      }
    }
    var next = 0;
    await Future.wait([
      for (var i = 0; i < math.max(64, processes * width * 2); i++)
        () async {
          while (next < todo.length) {
            await decide(todo[next++]);
          }
        }()
    ]);
    await Future.wait(ready);
    phases.done('mutants');
    // Whether a test hangs can depend on how busy the machine was, so each that
    // did is tried once more with nothing else going on.
    runners.calm = true;
    await Future.wait([
      for (final mutant in all.where((mutant) => mutant.hung != null))
        () async {
          final (file, numbers) = mutant.hung!;
          final program = _output['${mutant.id}'];
          final alone = program != null || coverage.maps[mutant.file]!.pointsAt(mutant.start)
              .any((point) => evidence.alone.contains(coverage.maps[mutant.file]!.index << 16 | point));
          var pool = runners;
          if (alone) {
            await processesOfTheirOwn.enter();
            pool = await Runners.start(
                program != null ? _launch(program) : _launch(_output['main']!, mutant: mutant.id), processes: 1, width: 1);
          }
          final result = await pool.run(job(file, mutant.id, numbers ?? tests[file].numbers));
          if (alone) {
            await pool.close();
            processesOfTheirOwn.leave();
          }
          mutant.runs++;
          if (result['outcome'] == 'passed') {
            wrong++;
            mutant.hung = null;
            mutant.killer = mutant.message = null;
            await decide(mutant);
          } else {
            confirmed++;
            if (result['outcome'] == 'failed') {
              mutant.status = 'killed';
              mutant.killer = '${tests[file].path}: ${result['failed']}';
            }
          }
        }()
    ]);
    phases.done('try again what hung');
    await runners.close();
    counts.addAll({
      'tests that fail without a mutant': broken,
      'found only by tests that do not reach them': second,
      'hung twice': confirmed,
      'hung only under load': wrong,
      'jobs': runners.jobs,
      'checks of a list of tests': valid.length,
      'runner processes': runners.started,
      'most jobs at once in a process': runners.widest,
      'files': {for (final test in tests) test.path: [test.numbers.length, test.whole, test.quiet, test.loops]},
      'reach unknown': unknown,
      'run in a process of their own': elsewhere,
      'places': {for (final place in Place.values) place.name: all.where((mutant) => mutant.place == place).length},
      'phases': phases.times,
    });
  }

  Map<String, int> get summary {
    final out = <String, int>{};
    for (final mutant in all) {
      out[mutant.status] = (out[mutant.status] ?? 0) + 1;
    }
    return out;
  }
}
