/// What a project's rewritten code calls. It notes which numbers each test
/// reached, by the test whose code runs.
///
/// Written so that every Dart with null safety reads it: it takes the language
/// version of the package it is put beside.
library supercov;

import 'dart:async';
import 'dart:convert';
import 'dart:developer' show Timeline;
import 'dart:typed_data';

import 'record_none.dart' if (dart.library.io) 'record.dart';
import 'settings.dart';

/// A project may have a name like it in scope where a probe stands.
export 'dart:core' show identical;

/// A probe skips the write when it already holds the name of the current
/// test. A callback can enter a finished test's zone while another test runs.
/// Check the zone before skipping, even if the running test reached this line.
String _epoch = '1';
String _key = '1';

@pragma('vm:prefer-inline')
String get e => identical(Zone.current, _zone) ? _key : _entered();

/// Resolve the owner once per zone change. A late callback's writes go
/// through the finished test's own set. No probe ever stores '!'.
String _entered() {
  final zone = Zone.current;
  _zoneOver = _attached.isEmpty ? null : _overIn(zone);
  _zone = zone;
  return _key = _zoneOver == null ? _epoch : '!';
}

/// Within one synchronous call the zone is the same when control returns
/// from a callback. Keep its key in a local without holding on to the test.
class Scope {
  String key;
  Scope(this.key);
}

final _finished = Scope('!');
Scope _scope = Scope(_epoch);
Scope get scope => identical(e, '!') ? _finished : _scope;

/// Even a synchronous caller that spans a test boundary must check again.
void _resetZone() {
  _zone = null;
  _scope.key = '!';
  _scope = Scope(_epoch);
}

/// The other side of `P?(a):n`, where P is true.
Never get n => throw StateError('supercov: nothing gets here');

/// True, whatever it is given.
@pragma('vm:prefer-inline')
bool b(Object _) => true;

/// Holds a number while a value is worked out.
class K {
  int m = 0;
}

/// What the numbers that no variable stands for were last noted for.
final List<String> _seen = List<String>.filled(numbers + 1, '');

/// Notes [number] unless what runs now was here.
@pragma('vm:prefer-inline')
void _note(int number) {
  if (!identical(_seen[number], e)) _seen[number] = h(number);
}

/// [_note] as something that is true: one of the ways to a condition that ends
/// a decision, each of which has a number of its own.
@pragma('vm:prefer-inline')
bool w(int number) {
  _note(number);
  return true;
}

/// The left side of `a ?? b`: whether it was used.
T l<T>(T a, int used) {
  if (a != null) _note(used);
  return a;
}

/// [l] for `a + (b ?? c)`, where `b` goes on having the type it has: an
/// assignment has that of what is assigned, and a call would have the one that
/// `+` asks for.
class L {
  const L();
  void operator []=(int used, dynamic a) {
    if (a != null) _note(used);
  }
}

const u = L();

/// `a ??= b`, which leaves [given] at 0 where it gave `a` nothing. The first
/// argument sets it to 0.
T z<T>(int _, T a, int given, int skipped) {
  if (given == 0) _note(skipped);
  return a;
}

/// [z] where the type is to stay as it is, as with [L]: a variable that may be
/// null and is given `a ??= b` is known not to be null after it.
class U {
  U(this.given, this.skipped) {
    given.m = 0;
  }

  final K given;
  final int skipped;

  void operator []=(int _, dynamic a) {
    if (given.m == 0) _note(skipped);
  }
}

/// What a `?.` is asked about.
T o<T>(T a, int none, int some) {
  _note(a == null ? none : some);
  return a;
}

/// [o] for `a?..b()`, as with [L]: what is given for null, and after it for
/// anything else.
class O {
  const O();
  void operator []=(int none, dynamic a) => _note(a == null ? none : none + 1);
}

const a = O();

/// The first `?.` of several in one chain. Where it finds null, the others
/// are not asked.
T p<T>(T a, int none, int some, K skipped) {
  skipped.m = a == null ? 1 : 0;
  return o(a, none, some);
}

/// Any other `?.` of the chain.
T q<T>(T a, int none, int some, K skipped) {
  if (skipped.m == 1) return a;
  if (a == null) skipped.m = 1;
  return o(a, none, some);
}

/// After [e] resolves the zone, note a number and return what its variable holds:
/// what runs now, or nothing where the code is that of a test already over.
String h(int number) {
  if (_attached.isEmpty) {
    if (!harness) put(_frame('A', [..._now(), number]));
    return _epoch;
  }
  // A nested call can have entered a different zone since the caller
  // captured its key. Resolve the owner again on a cache miss.
  if (!identical(Zone.current, _zone)) _entered();
  final over = _zoneOver;
  if (over != null) {
    if (over._afterwards.add(number)) over.numbers.add(number);
    _writeSoon(over);
    return '';
  }
  _unit.numbers.add(number);
  if (_invoker == null) _writeSoon(_unit);
  return _epoch;
}

// ---------------------------------------------------------------- the tests

/// The test files whose `main` ran in this isolate: one, unless something put
/// several into one.
final List<String> _attached = [];

/// A test, a set-up of several or what is between them.
class _Unit {
  _Unit(this.id, this.name, this.setUp);

  /// 0 for what is no test and no set-up.
  final int id;
  final String name;
  final bool setUp;

  /// What it reached and nothing wrote yet.
  final List<int> numbers = [];

  /// What it reached since it is over, which no variable says.
  final Set<int> _afterwards = {};
}

int _ids = 0;
int _names = 1;
_Unit _unit = _Unit(0, '', false);

/// The running test, as `package:test` has it, and which `main` it is of.
Object? _invoker;
int _by = 0;

/// What runs before the hooks of a test do: a set-up of several, or the hooks
/// `flutter_test_config.dart` puts before those of its files.
Object? _early;

/// What each test that is over ran as.
final Expando<_Unit> _over = Expando<_Unit>();

Zone? _zone;
_Unit? _zoneOver;

_Unit? _overIn(Zone zone) {
  final Object? invoker = zone[#test.invoker];
  if (invoker == null || identical(invoker, _invoker)) return null;
  final over = _over[invoker];
  if (over != null) return over;
  // What a set-up of several started counts for the test that runs now.
  if (_invoker == null && !identical(invoker, _early)) {
    final name = (invoker as dynamic).liveTest.test.name as String;
    final setUp = name.endsWith('(setUpAll)') || name.endsWith('(tearDownAll)');
    _next(_Unit(++_ids, name, setUp));
    _early = invoker;
    if (setUp) put(_began(_unit, _by, 0));
  }
  return null;
}

/// Makes [unit] what runs now.
void _next(_Unit unit) {
  final frames = _taken(_unit);
  if (_unit.setUp) {
    final result = (_early as dynamic).liveTest.state.result.toString();
    frames.add(_ends(_unit, result == 'success' ? 1 : 0));
  }
  _put(frames);
  _unit = unit;
  _early = null;
  _epoch = '${++_names}';
  _resetZone();
}

/// Notes that a test file's `main` runs, and returns its place.
int attached(String file) {
  _resetZone();
  _attached.add(file);
  put(_frame('F', _now(), file));
  return _attached.length - 1;
}

/// Whether one test file's `main` ran in this isolate.
bool get alone => _attached.length == 1;

/// A test begins. The `main` of one test file may call another's: then the
/// outer one's hooks come first, and count.
void begin(int by, Object invoker, String name, Iterable<String> tags) {
  if (identical(invoker, _invoker)) return;
  // One that failed and is tried again.
  final before = _over[invoker];
  if (_early == null || !identical(invoker, _early)) {
    _next(_Unit(++_ids, name, false));
  }
  _over[invoker] = null;
  _early = null;
  _resetZone();
  _invoker = invoker;
  _by = by;
  _put([
    _began(_unit, by, before == null ? 0 : before.id),
    for (final tag in tags) _frame('G', [_unit.id], tag),
  ]);
}

/// The running test is over. [status]: 0 failed, 1 passed, 2 skipped.
void end(int by, int status) {
  final invoker = _invoker;
  if (_by != by || invoker == null) return;
  _put([..._taken(_unit), _ends(_unit, status)]);
  _over[invoker] = _unit;
  _invoker = null;
  _next(_Unit(0, '', false));
}

/// Something failed a test once it was over.
void failed(Object invoker) {
  final unit = _over[invoker];
  if (unit != null) put(_ends(unit, 0));
}

/// What a test file declares: how many tests that are to run, and the names of
/// those that are not.
void declared(int by, int tests, List<String> skipped) {
  _put([
    _frame('N', [by, tests]),
    for (final name in skipped) _frame('S', [by], name),
  ]);
}

// --------------------------------------------------------------- the record

/// A frame of the record: a letter, how long it is, and what it says, which is
/// whole numbers of 32 bits and then text.
Uint8List _frame(String letter, List<int> numbers, [String text = '']) {
  final said = utf8.encode(text);
  final frame = Uint8List(5 + numbers.length * 4 + said.length);
  final written = ByteData.sublistView(frame)
    ..setUint8(0, letter.codeUnitAt(0))
    ..setUint32(1, frame.length - 5, Endian.little);
  var at = 5;
  for (final number in numbers) {
    written.setUint32(at, number, Endian.little);
    at += 4;
  }
  frame.setAll(at, said);
  return frame;
}

/// A number in two: a program compiled to JavaScript has none of 64 bits.
List<int> _halves(int number) =>
    [number % 0x100000000, number ~/ 0x100000000];

/// Now, by the machine's own clock, which every process of it shares: what an
/// isolate did is given to the test that ran at the time. The time of day moves
/// in steps of 15 ms on some Windows machines, long enough for several tests.
List<int> _now() => _halves(Timeline.now);

Uint8List _began(_Unit unit, int by, int instead) => _frame(
    'T', [unit.id, by, instead, unit.setUp ? 1 : 0, ..._now()], unit.name);

Uint8List _ends(_Unit unit, int status) =>
    _frame('E', [unit.id, status, ..._now()]);

/// What is noted for [unit] and was not written.
List<Uint8List> _taken(_Unit unit) {
  if (unit.numbers.isEmpty) return [];
  final frame = _frame('H', [unit.id, ...unit.numbers]);
  unit.numbers.clear();
  return [frame];
}

/// Writes frames in one go.
void _put(List<Uint8List> frames) {
  if (frames.isEmpty) return;
  if (frames.length == 1) return put(frames.single);
  final all = BytesBuilder(copy: false);
  frames.forEach(all.add);
  put(all.takeBytes());
}

/// What is to be written once the code that runs is done: nothing says that a
/// test file is over, and its isolate then ends.
final Set<_Unit> _waiting = {};

void _writeSoon(_Unit unit) {
  if (_waiting.isEmpty) {
    Zone.root.scheduleMicrotask(() {
      final units = _waiting.toList();
      _waiting.clear();
      _put([for (final unit in units) ..._taken(unit)]);
    });
  }
  _waiting.add(unit);
}
