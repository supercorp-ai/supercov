/// The two libraries the rewritten code uses, written into the workspace.
library;

/// Records points. Imported by every measured library.
String runtimeSource(String evidence) => '''
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

const _evidence = ${_quoted(evidence)};

/// The current stretch of time: a test, or what runs between two tests. A
/// point whose variable holds this number has been recorded in it.
int e = 1;

Never get n => throw StateError('supercov: not reached');

@pragma('vm:prefer-inline')
bool b(int _) => true;

/// One evaluation of a decision inside an expression.
class K {
  int m = 0;
}

/// Set by the program that runs mutants: nothing is recorded there.
bool off = false;

class _Scope {
  _Scope(this.name, this.kind);
  final String name;

  /// `test`, `setup` for setUpAll and tearDownAll, or `load`.
  final String kind;
  final points = <int>[];

  /// Points its own later work reached after it had ended.
  final late = <int>{};
  final vectors = <int, Set<int>>{};
  bool passed = true;
  int began = DateTime.now().microsecondsSinceEpoch;
  int ended = 0;
}

String? _file;

// Dart sets top-level variables on first use, so the first scope needs a name
// of its own: by the time the list is made, [_scope] may be a test already.
final _load = _Scope('', 'load');
var _scope = _load;
final _scopes = <_Scope>[_load];
final _finished = Expando<_Scope>();

/// The invoker of the running test. `null` before, between and after tests.
Object? _owner;
Object? _setup;
RandomAccessFile? _orphan;

/// Records point [id] and returns what its variable becomes: the current
/// stretch, or 0 when the work belongs to a test that is already over.
int h(int id) {
  if (_file == null) return _alone(id);
  final invoker = Zone.current[#test.invoker];
  if (!identical(invoker, _owner)) {
    if (invoker != null) {
      final over = _finished[invoker];
      if (over != null) {
        over.late.add(id);
        return 0;
      }
      // Work started by setUpAll counts for the test that runs now. Outside a
      // test it is the set-up itself, which gets a scope of its own.
      if (_owner == null && !identical(invoker, _setup)) {
        _setup = invoker;
        _open(_Scope((invoker as dynamic).liveTest.test.name as String, 'setup'));
      }
    }
  }
  _scope.points.add(id);
  return e;
}

/// Records one evaluation of decision [id] and clears its variable.
int v(int id, int mask) {
  (_scope.vectors[id] ??= {}).add(mask);
  return 0;
}

void _open(_Scope scope) {
  _scope.ended = DateTime.now().microsecondsSinceEpoch;
  _scope = scope;
  _scopes.add(scope);
  e++;
}

bool attached(String file) {
  if (off || _file != null) return true;
  _file = file;
  return false;
}

void begin(Object invoker, String name) {
  _owner = invoker;
  _open(_Scope(name, 'test'));
}

void end(bool passed) {
  _scope.passed = passed;
  _finished[_owner!] = _scope;
  _owner = null;
  _open(_Scope('', 'between'));
}

void close() {
  _scope.ended = DateTime.now().microsecondsSinceEpoch;
  for (final scope in _scopes) {
    scope.points.addAll(scope.late);
  }
  final scopes = [for (final scope in _scopes) if (scope.kind == 'test' || scope.points.isNotEmpty) scope];
  final header = utf8.encode(jsonEncode({
    'file': _file,
    'pid': pid,
    'scopes': [
      for (final scope in scopes)
        {
          'name': scope.name,
          'kind': scope.kind,
          'passed': scope.passed,
          'began': scope.began,
          'ended': scope.ended,
          'points': scope.points.length,
          if (scope.vectors.isNotEmpty)
            'vectors': [for (final MapEntry(:key, :value) in scope.vectors.entries) [key, ...value]],
        },
    ],
  }));
  final out = BytesBuilder(copy: false)
    ..add((ByteData(4)..setUint32(0, header.length, Endian.little)).buffer.asUint8List())
    ..add(header);
  for (final scope in scopes) {
    out.add(Int32List.fromList(scope.points).buffer.asUint8List());
  }
  final name = '\${_file!.replaceAll(RegExp(r'[^A-Za-z0-9]'), '_')}-\$pid-\${identityHashCode(Isolate.current)}';
  File('\$_evidence/\$name.run').writeAsBytesSync(out.takeBytes());
}

/// An isolate or a process no test file runs in: nothing says when it ends, so
/// each new point is written at once, with its time.
int _alone(int id) {
  final file = _orphan ??= File(
          '\$_evidence/alone-\$pid-\${DateTime.now().microsecondsSinceEpoch}-\${identityHashCode(Isolate.current)}.txt')
      .openSync(mode: FileMode.append);
  file.writeStringSync('\$pid \$id \${DateTime.now().microsecondsSinceEpoch}\\n');
  return e;
}
''';

/// Connects the recorder to `package:test_api`, which both `package:test` and
/// `flutter_test` are built on. Imported by the test files only.
String attachSource(String runtime) => '''
import 'package:test_api/backend.dart' show Declarer, Invoker;

import ${_quoted(runtime)} as s;

/// Called first in the `main` of a test file. What is registered first runs
/// first before a test and last after it.
void attach(String file) {
  final declarer = Declarer.current;
  if (declarer == null || s.attached(file)) return;
  declarer.setUp(() {
    final invoker = Invoker.current!;
    s.begin(invoker, invoker.liveTest.test.name);
  });
  declarer.tearDown(() => s.end(Invoker.current!.liveTest.state.result.isPassing));
  declarer.tearDownAll(s.close);
}
''';

String _quoted(String text) => "r'$text'";
