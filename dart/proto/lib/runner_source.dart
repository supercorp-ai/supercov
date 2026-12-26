/// The program that runs mutants. It holds every test file and stays up. Each
/// job gets an isolate of its own, in Flutter an engine of its own, so every
/// static variable starts afresh while compiled code is shared.
library;

String mutantRuntime = '''
import 'dart:io';

/// The mutant that is on. An isolate started by the code under test reads it
/// from the environment.
int m = int.parse(Platform.environment['SUPERCOV_MUTANT'] ?? '0');
bool reached = false;

@pragma('vm:prefer-inline')
bool r() {
  reached = true;
  return true;
}

int loops = 0;
int limit = 0x7fffffffffffffff;
void Function() stop = () {};

/// Counts one turn of a loop. A mutant that makes a loop endless is stopped
/// by its count, which does not depend on how busy the machine is.
@pragma('vm:prefer-inline')
bool t() {
  if (++loops > limit) stop();
  return true;
}

Never get n => throw StateError('supercov: not reached');
''';

String runnerSource({
  required bool flutter,
  required String runtime,
  required String recorder,
  required List<String> tests,
  required List<String?> configs,
}) =>
    '''
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
${flutter ? '''
import 'dart:ffi';
import 'dart:ui' show IsolateNameServer, PlatformDispatcher;
import 'package:flutter_test/flutter_test.dart' show LocalFileComparator, autoUpdateGoldenFiles, goldenFileComparator;
''' : ''}
import 'package:test_api/src/backend/declarer.dart';
import 'package:test_api/src/backend/group.dart';
import 'package:test_api/src/backend/invoker.dart';
import 'package:test_api/src/backend/live_test.dart';
import 'package:test_api/src/backend/operating_system.dart';
import 'package:test_api/src/backend/runtime.dart';
import 'package:test_api/src/backend/suite.dart';
import 'package:test_api/src/backend/suite_platform.dart';
import 'package:test_api/src/backend/test.dart';

import '$runtime' as s;
import '$recorder' as c;
${[for (final (i, test) in tests.indexed) "import '$test' as t$i;"].join('\n')}
${[
      for (final (i, config) in configs.indexed)
        if (config != null) "import '$config' as c$i;"
    ].join('\n')}

final _mains = <Function Function()>[${[for (var i = 0; i < tests.length; i++) '() => t$i.main'].join(', ')}];
final _wraps = <Function?>[${[
      for (final (i, config) in configs.indexed) config == null ? 'null' : 'c$i.testExecutable'
    ].join(', ')}];
const _paths = [${tests.map((test) => "'$test'").join(', ')}];

/// Runs the tests of one job and reports how they came out.
void _work(Map<String, Object?> job, void Function(Map<String, Object?>) done) {
  final clock = Stopwatch()..start();
  c.off = true;
  s.m = job['mutant'] as int;
  s.limit = job['loops'] as int;
  final file = job['file'] as int;
  final names = (job['names'] as List?)?.cast<String>();
  final numbers = (job['tests'] as List?)?.cast<int>().toSet();
  final ran = <Object?>[];
  String? failed, message;
  void finish(String outcome) => done({
        'id': job['id'],
        'outcome': outcome,
        'reached': s.reached,
        'loops': s.loops,
        'micros': clock.elapsedMicroseconds,
        'failed': failed,
        'message': message,
        'ran': ran,
      });
  s.stop = () => finish('loop');
  runZonedGuarded(() async {
    final declarer = Declarer();
    final main = _mains[file]();
    final wrap = _wraps[file];
    await declarer.declare(() => wrap == null ? main() : wrap(main));
    final suite = Suite(declarer.build(), SuitePlatform(Runtime.vm, os: OperatingSystem.findByIoName(Platform.operatingSystem)),
        path: _paths[file], ignoreTimeouts: true);
    final wanted = <Test, int>{};
    final left = <String, int>{};
    for (final name in names ?? const <String>[]) {
      left[name] = (left[name] ?? 0) + 1;
    }
    var number = 0;
    bool choose(Group group) {
      var any = false;
      for (final entry in group.entries) {
        if (entry is Group) {
          any = choose(entry) || any;
        } else if (entry is Test) {
          final own = number++;
          if (entry.metadata.skip) continue;
          if (numbers != null ? !numbers.contains(own) : names != null && (left[entry.name] ?? 0) == 0) continue;
          if (names != null) left[entry.name] = left[entry.name]! - 1;
          wanted[entry] = own;
          any = true;
        }
      }
      return any;
    }

    choose(suite.group);
    final lives = <LiveTest>[];
    Future<bool> run(Test test, List<Group> parents, int number) async {
      final live = test.load(suite, groups: parents);
      final began = clock.elapsedMicroseconds, loops = s.loops;
      lives.add(live);
      await Future.microtask(live.run);
      await Future(() {});
      final passed = live.state.result.isPassing;
      ran.add([number, test.name, passed, clock.elapsedMicroseconds - began, s.loops - loops]);
      if (!passed) {
        failed = test.name;
        if (live.errors.isNotEmpty) message = '\${live.errors.first.error}';
      }
      return passed;
    }

    bool holds(Group group) => group.entries.any((entry) => entry is Group ? holds(entry) : wanted.containsKey(entry));
    Future<bool> walk(Group group, List<Group> parents) async {
      if (!holds(group)) return true;
      final inside = [...parents, group];
      if (group.setUpAll case final test? when !await run(test, inside, -1)) return false;
      for (final entry in group.entries) {
        if (entry is Group) {
          if (!await walk(entry, inside)) return false;
        } else if (wanted[entry] case final number?) {
          if (!await run(entry as Test, inside, number)) return false;
        }
      }
      if (group.tearDownAll case final test? when !await run(test, inside, -2)) return false;
      return true;
    }

    var passed = false;
    await runZoned(
        () => Invoker.guard(() async {
              passed = await walk(suite.group, const []);
            }),
        zoneValues: {#test.declarer: declarer});
    // A test can still fail after it ended.
    for (final live in lives) {
      if (passed && live.state.result.isFailing) {
        passed = false;
        failed = live.test.name;
        if (live.errors.isNotEmpty) message = '\${live.errors.first.error}';
      }
    }
    finish(passed ? 'passed' : 'failed');
  }, (error, stack) {
    failed ??= '(outside the tests)';
    message ??= '\$error';
    finish('failed');
  }, zoneSpecification: ZoneSpecification(print: (_, _, _, _) {}));
}

late final Socket _socket;
void _answer(Map<String, Object?> result) => _socket.writeln(jsonEncode(result));

Future<void> _connect(void Function(Map<String, Object?>) start) async {
  _socket = await Socket.connect('127.0.0.1', int.parse(Platform.environment['SUPERCOV_PORT']!));
  _socket.setOption(SocketOption.tcpNoDelay, true);
  _answer({'hello': int.parse(Platform.environment['SUPERCOV_RUNNER']!)});
  utf8.decoder.bind(_socket).transform(const LineSplitter()).listen(
      (line) => start(jsonDecode(line) as Map<String, Object?>),
      onDone: () => exit(0));
}

/// Waits for a job's isolate. When it ends without an answer, its tests wait
/// for something that can no longer happen.
class _Watch {
  _Watch(this.job) {
    port.handler = (Object? message) {
      if (message is String) {
        end(jsonDecode(message) as Map<String, Object?>);
      } else if (message is List && message.length == 2 && message[0] is String) {
        end({'id': job['id'], 'outcome': 'failed', 'failed': '(isolate)', 'message': message[0]});
      } else if (message == null) {
        end({'id': job['id'], 'outcome': 'stuck'});
      }
    };
    timer = Timer(Duration(milliseconds: job['wall'] as int), () {
      stop?.call();
      end({'id': job['id'], 'outcome': 'late'});
    });
  }
  final Map<String, Object?> job;
  final port = RawReceivePort();
  late final Timer timer;
  void Function()? stop;
  bool over = false;
  void end(Map<String, Object?> result) {
    if (over) return;
    over = true;
    timer.cancel();
    port.close();
    _answer(result);
  }
}

${flutter ? _engines : _isolates}
''';

const _isolates = '''
void _child(List<Object?> message) {
  final port = message[0] as SendPort;
  _work(jsonDecode(message[1] as String) as Map<String, Object?>, (result) => Isolate.exit(port, jsonEncode(result)));
}

Future<void> main() => _connect((job) async {
      final watch = _Watch(job);
      final isolate = await Isolate.spawn(_child, [watch.port.sendPort, jsonEncode(job)],
          onExit: watch.port.sendPort, onError: watch.port.sendPort);
      watch.stop = () => isolate.kill(priority: Isolate.immediate);
    });
''';

const _engines = r'''
final _malloc = DynamicLibrary.process().lookupFunction<Pointer<Uint8> Function(IntPtr), Pointer<Uint8> Function(int)>('malloc');
final _free = DynamicLibrary.process().lookupFunction<Void Function(Pointer<Uint8>), void Function(Pointer<Uint8>)>('free');
final _spawn = DynamicLibrary.process()
    .lookupFunction<Void Function(Pointer<Uint8>, Pointer<Uint8>), void Function(Pointer<Uint8>, Pointer<Uint8>)>('Spawn');
final _allowExit = DynamicLibrary.process().lookupFunction<Void Function(), void Function()>('ForceShutdownIsolate');

Pointer<Uint8> _text(String text) {
  final bytes = utf8.encode(text);
  final pointer = _malloc(bytes.length + 1);
  pointer.asTypedList(bytes.length + 1)
    ..setAll(0, bytes)
    ..[bytes.length] = 0;
  return pointer;
}

@pragma('vm:entry-point')
void child() {
  final job = jsonDecode(PlatformDispatcher.instance.defaultRouteName) as Map<String, Object?>;
  final port = IsolateNameServer.lookupPortByName('supercov-${job['id']}')!;
  Isolate.current.addOnExitListener(port);
  goldenFileComparator = LocalFileComparator(Uri.parse(_paths[job['file'] as int]));
  autoUpdateGoldenFiles = false;
  _work(job, (result) {
    _allowExit();
    Isolate.exit(port, jsonEncode(result));
  });
}

@pragma('vm:entry-point')
void main() {
  _connect((job) {
    final watch = _Watch(job);
    IsolateNameServer.registerPortWithName(watch.port.sendPort, 'supercov-${job['id']}');
    final entry = _text('child'), route = _text(jsonEncode(job));
    _spawn(entry, route);
    _free(entry);
    _free(route);
  });
}
''';
