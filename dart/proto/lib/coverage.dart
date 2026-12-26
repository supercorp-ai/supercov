import 'dart:convert';
import 'dart:io';

import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:path/path.dart' as p;

import 'edits.dart';
import 'evidence.dart';
import 'instrument.dart';
import 'mcdc.dart';
import 'model.dart';
import 'runtime.dart';
import 'workspace.dart';

/// Times the phases of a run.
class Phases {
  final _watch = Stopwatch()..start();
  final times = <String, int>{};
  void done(String name) {
    times[name] = _watch.elapsedMilliseconds;
    _watch.reset();
  }

  @override
  String toString() => times.entries.map((e) => '${e.key} ${e.value} ms').join(', ');
}

class Coverage {
  Coverage(this.workspace);
  final Workspace workspace;
  final maps = <String, SourceMap>{};

  String get _runtime => p.join(workspace.state, 'runtime.dart');
  String get _attach => p.join(workspace.state, 'attach.dart');
  File get _manifest => File(p.join(workspace.state, 'manifest.json'));

  static bool _isTest(String relative) => relative.startsWith('test/') && relative.endsWith('_test.dart');

  /// Copies the project and rewrites what changed since the last run.
  void prepare() {
    final inside = p.relative(workspace.package, from: workspace.root);
    String? own(String relative) {
      if (inside == '.') return relative;
      return relative.startsWith('$inside/') ? relative.substring(inside.length + 1) : null;
    }

    bool written(String relative) {
      final path = own(relative);
      return path != null && path.endsWith('.dart') && (path.startsWith('lib/') || _isTest(path));
    }

    workspace.sync(written);
    final old = _manifest.existsSync()
        ? (jsonDecode(_manifest.readAsStringSync()) as Map<String, Object?>)
        : const <String, Object?>{};
    final files = ((old['files'] ?? const {}) as Map).cast<String, Object?>();
    final next = <String, Object?>{};
    var free = 0;
    for (final row in files.values.cast<Map>()) {
      final index = (row['map'] as Map)['index'] as int;
      if (index >= free) free = index + 1;
    }
    File(_runtime)
      ..createSync(recursive: true)
      ..writeAsStringSync(runtimeSource(workspace.evidence));
    File(_attach).writeAsStringSync(attachSource(p.toUri(_runtime).toString()));

    for (final directory in ['lib', 'test']) {
      final root = Directory(p.join(workspace.package, directory));
      if (!root.existsSync()) continue;
      for (final file in root.listSync(recursive: true).whereType<File>()) {
        final relative = p.relative(file.path, from: workspace.package);
        if (!relative.endsWith('.dart') || directory == 'test' && !_isTest(relative)) continue;
        final stat = file.statSync();
        final stamp = '${stat.size}/${stat.modified.microsecondsSinceEpoch}';
        final known = files[relative] as Map?;
        final target = File(p.join(workspace.packageCopy, relative));
        if (known != null && known['stamp'] == stamp && target.existsSync()) {
          next[relative] = known;
        } else {
          final source = file.readAsStringSync();
          final index = known == null ? free++ : (known['map'] as Map)['index'] as int;
          final String text;
          final SourceMap map;
          if (directory == 'lib') {
            final result = instrument(
                path: relative,
                source: source,
                index: index,
                runtime: p.toUri(_runtime).toString(),
                language: workspace.language);
            text = result.text;
            map = result.map;
          } else {
            text = _attached(relative, source);
            map = SourceMap(relative, index);
          }
          target
            ..createSync(recursive: true)
            ..writeAsStringSync(text);
          next[relative] = {'stamp': stamp, 'map': map.toJson()};
        }
        if (directory == 'lib') {
          maps[relative] = SourceMap.fromJson(((next[relative] as Map)['map'] as Map).cast<String, Object?>());
        }
      }
    }
    _manifest.writeAsStringSync(jsonEncode({'files': next}));
  }

  /// Adds the call that connects the recorder to the start of `main`.
  String _attached(String relative, String source) {
    final parsed =
        parseString(content: source, path: relative, featureSet: featuresFor(workspace.language), throwIfDiagnostics: false);
    final unit = parsed.unit;
    final main = unit.declarations
        .whereType<FunctionDeclaration>()
        .where((declaration) => declaration.name.lexeme == 'main')
        .firstOrNull;
    if (main == null || parsed.errors.isNotEmpty) return source;
    final edits = Edits(source);
    if (!isPart(unit)) {
      edits.open(importOffset(unit), "import '${p.toUri(_attach)}' as _\$sc;");
    }
    final call = "_\$sc.attach(r'$relative');";
    switch (main.functionExpression.body) {
      case BlockFunctionBody(:final block):
        edits.close(block.leftBracket.end, call);
      case ExpressionFunctionBody(:final functionDefinition, :final semicolon):
        edits.replace(functionDefinition.offset, functionDefinition.end, '{${call}return ');
        if (semicolon != null) edits.close(semicolon.end, '}');
      default:
    }
    return edits.render();
  }

  Future<int> run(List<String> command, {bool quiet = false}) async {
    final evidence = Directory(workspace.evidence);
    if (evidence.existsSync()) evidence.deleteSync(recursive: true);
    evidence.createSync(recursive: true);
    final process = await Process.start(command.first, command.skip(1).toList(),
        workingDirectory: workspace.packageCopy, mode: ProcessStartMode.inheritStdio);
    return process.exitCode;
  }

  /// Writes `report.json` and `lcov.info` to [out] and prints the totals.
  Map<String, Object?> report(String out, {bool perTest = false}) {
    final evidence = Evidence.read(workspace.evidence);
    Directory(out).createSync(recursive: true);
    var lines = 0, linesRan = 0, arms = 0, armsRan = 0, atoms = 0, atomsShown = 0, outcomes = 0, outcomesRan = 0;
    var functions = 0, functionsRan = 0, statements = 0, statementsRan = 0, masked = 0, decisions = 0;
    final unmeasured = <String, int>{};
    final skipped = <String, String>{};
    final lcov = StringBuffer();
    final files = <String, Object?>{};
    final names = maps.keys.toList()..sort();
    for (final name in names) {
      final map = maps[name]!;
      if (map.skipped != null) {
        skipped[name] = map.skipped!;
        continue;
      }
      map.unmeasured.forEach((kind, count) => unmeasured[kind] = (unmeasured[kind] ?? 0) + count);
      bool ran(int point) => evidence.reached.contains(map.index << 16 | point);
      lcov.writeln('SF:$name');
      final state = <String, int>{};
      for (final line in map.lines.keys.toList()..sort()) {
        final hit = map.lines[line]!.any(ran);
        lines++;
        if (hit) linesRan++;
        state['$line'] = hit ? 1 : 0;
        lcov.writeln('DA:$line,${hit ? 1 : 0}');
      }
      final source = File(p.join(workspace.package, name)).readAsStringSync();
      final starts = [0, for (var i = 0; i < source.length; i++) if (source.codeUnitAt(i) == 10) i + 1];
      int lineOf(int offset) {
        var low = 0, high = starts.length - 1;
        while (low < high) {
          final middle = (low + high + 1) >> 1;
          if (starts[middle] <= offset) {
            low = middle;
          } else {
            high = middle - 1;
          }
        }
        return low + 1;
      }

      // Where the code of each point starts, to compare with other tools.
      final at = <int, int>{};
      for (final span in [...map.statements, ...map.regions]) {
        final line = lineOf(span.start);
        if (line < (at[span.point] ?? 1 << 30)) at[span.point] = line;
      }
      final branchRows = <List<Object?>>[];
      for (final branch in map.branches) {
        for (final (i, point) in branch.points.indexed) {
          arms++;
          final hit = ran(point);
          if (hit) armsRan++;
          branchRows.add([branch.kind, branch.line, i, hit ? 1 : 0, at[point]]);
          lcov.writeln('BRDA:${branch.line},${branch.offset},$i,${hit ? 1 : 0}');
        }
      }
      lcov.writeln('end_of_record');
      for (final function in map.functions) {
        functions++;
        if (ran(function.point)) functionsRan++;
      }
      for (final statement in map.statements) {
        statements++;
        if (ran(statement.point)) statementsRan++;
      }
      final decisionRows = <List<Object?>>[];
      for (final decision in map.decisions) {
        decisions++;
        if (decision.mask != null) masked++;
        final shown = DecisionGraph(decision)
            .shown(ran, evidence.vectors[map.index << 16 | (decision.mask ?? 0)] ?? const <int>{});
        atoms += shown.length;
        atomsShown += shown.where((it) => it).length;
        for (final atom in decision.atoms) {
          for (final point in atom.skip(1)) {
            if (point < 0) continue;
            outcomes++;
            if (ran(point)) outcomesRan++;
          }
        }
        decisionRows.add([decision.line, decision.shape, shown]);
      }
      files[name] = {
        'lines': state,
        'branches': branchRows,
        'decisions': decisionRows,
        'functions': [for (final function in map.functions) [function.name, function.line, ran(function.point) ? 1 : 0]],
      };
    }
    final tests = evidence.scopes.where((scope) => scope.kind == 'test').toList();
    final totals = <String, Object?>{
      'tests': tests.length,
      'failed': tests.where((test) => !test.passed).length,
      'testFiles': {for (final test in tests) test.file}.length,
      'lines': [linesRan, lines],
      'statements': [statementsRan, statements],
      'functions': [functionsRan, functions],
      'branches': [armsRan, arms],
      'conditionOutcomes': [outcomesRan, outcomes],
      'mcdc': [atomsShown, atoms],
      'decisions': decisions,
      'decisionsWithMask': masked,
      'points': maps.values.fold<int>(0, (sum, map) => sum + map.points),
      'reachedInOtherIsolates': evidence.alone.length,
      'unmeasured': unmeasured,
      'skipped': skipped,
    };
    File(p.join(out, 'lcov.info')).writeAsStringSync(lcov.toString());
    File(p.join(out, 'report.json')).writeAsStringSync(jsonEncode({
      'totals': totals,
      'files': files,
      'tests': [
        for (final scope in evidence.scopes)
          {
            'file': scope.file,
            'name': scope.name,
            'kind': scope.kind,
            'passed': scope.passed,
            'micros': scope.micros,
            'points': scope.points.length,
            if (perTest) 'lines': _linesOf(scope),
          }
      ],
    }));
    return totals;
  }

  /// The lines one test reached, by file.
  Map<String, List<int>> _linesOf(Scope scope) => {
        for (final MapEntry(key: name, value: map) in maps.entries)
          if (scope.points.any((id) => id >> 16 == map.index))
            name: [
              for (final MapEntry(key: line, value: points) in map.lines.entries)
                if (points.any((point) => scope.points.contains(map.index << 16 | point))) line,
            ]..sort(),
      };
}
