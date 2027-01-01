// @dart=3.0
/// The program that runs mutants. It holds every test file of a package and
/// stays up. Each job gets an isolate of its own, in Flutter an engine of its
/// own, so that every static variable starts afresh while the compiled code is
/// shared.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';

import 'package:test_api/src/backend/declarer.dart';
import 'package:test_api/src/backend/group.dart';
import 'package:test_api/src/backend/invoker.dart';
import 'package:test_api/src/backend/live_test.dart';
import 'package:test_api/src/backend/operating_system.dart';
import 'package:test_api/src/backend/runtime.dart';
import 'package:test_api/src/backend/suite.dart';
import 'package:test_api/src/backend/suite_platform.dart';
import 'package:test_api/src/backend/test.dart';

import 'mutants.dart' as s;
import 'titles.dart';

typedef Json = Map<String, Object?>;

/// A test file: where it is, what gives its `main`, and what the package wraps
/// around the tests of its folder.
class TestFile {
  const TestFile(this.path, this.main, [this.wrap]);
  final String path;
  final Function Function() main;
  final Function? wrap;
}

/// What the tests of a file ask the program that runs them on, if they can.
Object Function(String path)? channel;

/// Runs the tests of one job and reports how they came out. [tell] gets a port
/// first: each time it is asked, it checks whether the tests still do anything.
void work(List<TestFile> files, Json job, bool engine, void Function(Object) tell, void Function(Json) done) {
  final clock = Stopwatch()..start();
  s.ours = true;
  s.m = job['mutant'] as int;
  s.limit = job['loops'] as int;
  final file = files[job['file'] as int];
  final numbers = (job['tests'] as List?)?.cast<int>().toSet();
  final names = (job['names'] as List?)?.cast<String>().toSet();
  final ran = <Object?>[];
  String? failed, message;
  // How often the tests' code ran, and when each of their real timers is due.
  var turns = 0;
  // Without a mutant it is also noted which tests wait for real time, or for
  // anything outside their isolate: a busy machine alone can make those fail.
  final watched = s.m == 0;
  var inside = 0, waited = false;
  R within<R>(R Function() body) {
    if (inside == 0) waited = true;
    inside++;
    try {
      return body();
    } finally {
      inside--;
    }
  }

  // Left to itself the root zone enters [zone] on its own for every microtask
  // and timer, which would look like a call from outside.
  void Function() later(Zone zone, void Function() body) {
    if (inside == 0) waited = true;
    return () {
      inside++;
      try {
        zone.runGuarded(body);
      } finally {
        inside--;
      }
    };
  }

  final timers = <Timer, int>{};
  // How long the running test may do nothing before it fails by itself. Null
  // when that is not known or it has no such limit.
  final usual = job['limit'] as int?;
  int? limit;
  var quiet = 0;
  Json result(String outcome) => {
        'id': job['id'],
        'outcome': outcome,
        'reached': s.reached,
        'loops': s.loops,
        'turns': turns,
        'micros': clock.elapsedMicroseconds,
        'quiet': quiet,
        'failed': failed,
        'message': message,
        'ran': ran,
      };
  void finish(String outcome) => done(result(outcome));
  s.stop = () => finish('loop');
  // An endless chain of futures is never silent and holds no loop to count.
  final most = job['turns'] as int;
  void turn() {
    if (++turns > most) finish('loop');
  }

  // Tests that wait with no timer due in time can only be woken from outside.
  // After much more silence than without a mutant they are given up on. Silence
  // is counted in questions, each asked a while after the last answer, so that
  // a busy machine only makes it longer.
  final wall = (job['wall'] as int) * 1000, patience = job['patience'] as int;
  var seen = 0, silent = 0;
  final asked = RawReceivePort();
  // The engine of a Flutter test is deleted once it has no such port. An
  // isolate with nothing left to wait for may end, which tells at once.
  if (!engine) {
    try {
      (asked as dynamic).keepIsolateAlive = false;
    } on NoSuchMethodError {
      // Dart 3.0 has no such ports. The silence tells there.
    }
  }
  asked.handler = (Object? _) {
    // Dart can lose track of a timer while others in the process come and go:
    // it then fires up to two minutes late. A timer without delay runs all
    // that are due (dart-lang/sdk issue 65320).
    Timer.run(() {});
    timers.removeWhere((timer, _) => !timer.isActive);
    final now = clock.elapsedMicroseconds;
    // The test fails before a timer beyond its own limit is due. A server of
    // dart:io has one of two minutes.
    final own = limit;
    final latest = own == null || now + own > wall ? wall : now + own;
    if (turns != seen || timers.values.any((due) => due < latest)) {
      seen = turns;
      silent = 0;
    } else if (++silent > quiet) {
      quiet = silent;
    }
    if (silent >= patience) return finish('stuck');
    tell(true);
  };
  tell(asked.sendPort);
  runZonedGuarded(() async {
    final declarer = Declarer();
    final main = file.main();
    final wrap = file.wrap;
    await declarer.declare(() => wrap == null ? main() : wrap(main));
    final suite = Suite(
        declarer.build(), SuitePlatform(Runtime.vm, os: OperatingSystem.findByIoName(Platform.operatingSystem)),
        path: file.path, ignoreTimeouts: true);
    final all = declarations(suite.group);
    // Mutant jobs already select tests by number. Only the initial pass
    // needs to match the names in the coverage report.
    final titles = names == null ? const <Test, String>{} : repeatedTitles(all.keys);
    // A report from before repeated titles were numbered asks for all of
    // them under the same name.
    String title(Test test) {
      final own = titles[test];
      if (own == null || names!.contains(test.name)) return test.name;
      return own;
    }

    all.removeWhere((_, own) => own < 0);
    // Without a mutant the pass asks by name. Names that a test file makes anew
    // each time are none it knows, and then all that there are are meant.
    final wanted = {
      for (final MapEntry(:key, :value) in all.entries)
        if (names == null ? numbers!.contains(value) : names.contains(title(key))) key: value,
    };
    if (names != null && wanted.length < names.length && all.length == names.length) wanted.addAll(all);
    final lives = <LiveTest>[];
    Future<bool> run(Test test, List<Group> parents, int number) async {
      final live = test.load(suite, groups: parents);
      final began = clock.elapsedMicroseconds;
      lives.add(live);
      limit = usual == null ? null : test.metadata.timeout.apply(Duration(milliseconds: usual))?.inMicroseconds;
      waited = s.collected = false;
      final printed = StringBuffer();
      live.onMessage.listen((said) {
        if (printed.length < 100000) printed.writeln(said.text);
      });
      // An assertion can fail before an expectAsync callback that will
      // never run. The isolate can then exit without live.run returning.
      // Keep that failure in reserve while the test finishes normally.
      var ended = false;
      if (!watched) {
        live.onError.listen((error) {
          if (ended) return;
          Timer.run(() {
            if (ended || !live.state.result.isFailing) return;
            final name = title(test);
            tell(result('failed')
              ..['failed'] = name
              ..['message'] = '${error.error}'
              ..['ran'] = [...ran, [number, name, false, clock.elapsedMicroseconds - began, waited, s.collected]]);
          });
        });
      }
      await Future.microtask(live.run);
      ended = true;
      await Future(() {});
      final passed = live.state.result.isPassing;
      ran.add([number, title(test), passed, clock.elapsedMicroseconds - began, waited, s.collected]);
      if (!passed) {
        failed = title(test);
        // Flutter prints what a widget test failed on, and names no more than
        // the test in what it throws.
        message = RegExp(r'The following [^\n]* thrown[^\n]*:\n([\s\S]*?)\n\n').firstMatch('$printed')?.group(1);
        if (live.errors.isNotEmpty) message ??= '${live.errors.first.error}';
      }
      return passed;
    }

    bool holds(Group group) => group.entries.any((entry) => entry is Group ? holds(entry) : wanted.containsKey(entry));
    // With a mutant the first failure settles it. Without one the other tests
    // still have to show that they can be used.
    Future<bool> walk(Group group, List<Group> parents) async {
      if (!holds(group)) return true;
      final path = [...parents, group];
      var good = true;
      final before = group.setUpAll, after = group.tearDownAll;
      if (before != null && !await run(before, path, -1)) return false;
      for (final entry in group.entries) {
        final number = wanted[entry];
        if (entry is Group) {
          good = await walk(entry, path) && good;
        } else if (number != null) {
          good = await run(entry as Test, path, number) && good;
        }
        if (!good && !watched) return false;
      }
      if (after != null && !await run(after, path, -2)) return false;
      return good;
    }

    var passed = false;
    await runZoned(
        () => Invoker.guard(() async {
              passed = await walk(suite.group, const []);
            }),
        zoneValues: {
          #test.declarer: declarer,
          if (channel != null) #test.runner.test_channel: channel!(file.path),
        });
    // A test can still fail after it ended.
    for (final live in lives) {
      if (passed && live.state.result.isFailing) {
        passed = false;
        failed = title(live.test);
        if (live.errors.isNotEmpty) message = '${live.errors.first.error}';
      }
    }
    finish(passed ? 'passed' : 'failed');
  }, (error, stack) {
    failed ??= '';
    message ??= '$error';
    finish('failed');
  },
      zoneSpecification: ZoneSpecification(
        print: (self, parent, zone, line) {},
        run: <R>(Zone self, ZoneDelegate parent, Zone zone, R Function() body) {
          turn();
          return watched ? within(() => parent.run(zone, body)) : parent.run(zone, body);
        },
        runUnary: <R, A>(Zone self, ZoneDelegate parent, Zone zone, R Function(A) body, A a) {
          turn();
          return watched ? within(() => parent.runUnary(zone, body, a)) : parent.runUnary(zone, body, a);
        },
        runBinary: <R, A, B>(Zone self, ZoneDelegate parent, Zone zone, R Function(A, B) body, A a, B b) {
          turn();
          return watched ? within(() => parent.runBinary(zone, body, a, b)) : parent.runBinary(zone, body, a, b);
        },
        scheduleMicrotask:
            watched ? (self, parent, zone, body) => Zone.root.scheduleMicrotask(later(zone, body)) : null,
        createTimer: (self, parent, zone, after, body) {
          if (after > Duration.zero) waited = true;
          final timer =
              watched ? Zone.root.createTimer(after, later(zone, body)) : parent.createTimer(zone, after, body);
          timers[timer] = clock.elapsedMicroseconds + after.inMicroseconds;
          return timer;
        },
        createPeriodicTimer: (self, parent, zone, every, body) {
          waited = true;
          final timer = parent.createPeriodicTimer(zone, every, (timer) {
            timers[timer] = clock.elapsedMicroseconds + every.inMicroseconds;
            body(timer);
          });
          timers[timer] = clock.elapsedMicroseconds + every.inMicroseconds;
          return timer;
        },
      ));
}

late final Socket _socket;

/// What JSON escapes, and half of a character that UTF-16 writes as two.
final _escape = RegExp(r'\\(?:u[dD][89a-fA-F][0-9a-fA-F]{2}|.)');

/// Sends the pass a line. A test may fail with half of a character in what it
/// says, which other readers of JSON refuse.
void answer(Json result) => _socket.writeln(jsonEncode(result)
    .replaceAllMapped(_escape, (found) => found[0]!.length > 2 ? r'\ufffd' : found[0]!));

/// Connects to the pass, and gives [start] each job. [single] says that this
/// process runs one job and ends.
Future<void> connect(void Function(Json) start, {bool single = false}) async {
  s.ours = true;
  final environment = Platform.environment;
  final address = environment['SUPERCOV_SOCKET']!, port = int.parse(environment['SUPERCOV_PORT']!);
  _socket = await Socket.connect(
      port == 0 ? InternetAddress(address, type: InternetAddressType.unix) : InternetAddress(address), port);
  if (port != 0) _socket.setOption(SocketOption.tcpNoDelay, true);
  answer({'hello': environment['SUPERCOV_RUNNER'], 'single': single});
  utf8.decoder.bind(_socket).transform(const LineSplitter()).listen((line) {
    if (line.isNotEmpty) return start(jsonDecode(line) as Json);
    // An empty line is the clock: this process cannot trust its own timers.
    for (final watch in _watches.toList()) {
      watch.tick();
    }
  }, onDone: () => exit(0), onError: (Object _) => exit(0));
}

final _watches = <Watch>{};

/// Waits for a job's isolate. When it ends without an answer, its tests wait
/// for something that can no longer happen.
class Watch {
  Watch(this.job, {this.last}) {
    _watches.add(this);
    port.handler = (Object? message) {
      if (message is SendPort) {
        check = message;
        answered = clock.elapsedMilliseconds;
      } else if (message is bool) {
        asked = false;
        answered = clock.elapsedMilliseconds;
      } else if (message is String) {
        end(jsonDecode(message) as Json);
      } else if (message is Json) {
        failure ??= message;
      } else if (message is List && message.length == 2 && message[0] is String) {
        end({'id': job['id'], 'outcome': 'failed', 'failed': '', 'message': message[0]});
      } else if (message == null) {
        end({'id': job['id'], 'outcome': 'stuck'});
      }
    };
  }

  /// Asks a while after the last answer, and gives up at the time limit.
  void tick() {
    final now = clock.elapsedMilliseconds;
    if (now >= (job['wall'] as int)) {
      stop?.call();
      end({'id': job['id'], 'outcome': 'late'});
    } else if (check != null && !asked && now - answered >= 100) {
      asked = true;
      check!.send(null);
    }
  }

  final Json job;

  /// What is done once it has ended.
  final void Function()? last;
  final port = RawReceivePort();
  final clock = Stopwatch()..start();
  SendPort? check;
  int answered = 0;
  bool asked = false;
  Json? failure;
  void Function()? stop;
  bool _over = false;
  void end(Json result) {
    if (_over) return;
    _over = true;
    _watches.remove(this);
    port.close();
    final timedOut = result['outcome'] == 'stuck' || result['outcome'] == 'late';
    answer(timedOut ? failure ?? result : result);
    last?.call();
  }

  /// Ends the process with what was answered on its way.
  static Future<void> leave() async {
    await _socket.flush();
    await _socket.close();
    exit(0);
  }
}

late List<TestFile> _files;

void _child(List<Object?> message) {
  final port = message[0] as SendPort;
  // The isolate has this library's own variables, not what `run` was given.
  _files = (message[2] as List<TestFile> Function())();
  work(_files, jsonDecode(message[1] as String) as Json, false, port.send,
      (result) => Isolate.exit(port, jsonEncode(result)));
}

/// Runs each job in an isolate. [files] is a function of the program's own.
Future<void> run(List<TestFile> Function() files) => connect((job) async {
      final watch = Watch(job);
      final isolate = await Isolate.spawn(_child, [watch.port.sendPort, jsonEncode(job), files],
          onExit: watch.port.sendPort, onError: watch.port.sendPort);
      watch.stop = () => isolate.kill(priority: Isolate.immediate);
    });
