/// Tells the record which test runs. Both `package:test` and `flutter_test`
/// are made of `package:test_api`, whose own hooks these are. Only test files
/// import this.
library supercov.attach;

import 'package:test_api/src/backend/declarer.dart';
import 'package:test_api/src/backend/group.dart';
import 'package:test_api/src/backend/invoker.dart';
import 'package:test_api/src/backend/live_test.dart';
import 'package:test_api/src/backend/state.dart';

import 'supercov.dart' as record;

export 'supercov.dart' show n;

/// Called first in a test file's `main`, so its hooks are the first to run
/// before a test and the last after it. Always true.
bool attach(String file) {
  final declarer = Declarer.current;
  // Without a runner around it, a test file has no hooks to give.
  if (declarer == null) return true;
  final by = record.attached(file);
  LiveTest? last;
  declarer.setUp(() {
    final invoker = Invoker.current!;
    final test = invoker.liveTest;
    if (last == null && record.alone) _declare(by, test.suite.group);
    // One that is tried again was listened to before.
    if (!identical(test, last)) test.onError.listen((_) => record.failed(invoker));
    last = test;
    record.begin(by, invoker, test.test.name, test.test.metadata.tags);
  });
  declarer.tearDown(() {
    final result = Invoker.current!.liveTest.state.result;
    final passed = result == Result.success;
    record.end(by, result == Result.skipped ? 2 : (passed ? 1 : 0));
  });
  return true;
}

/// Tells which tests are declared: one that is skipped has no hooks run.
void _declare(int by, Group all) {
  final skipped = <String>[];
  var tests = 0;
  void walk(Group group, bool skip) {
    for (final entry in group.entries) {
      final left = skip || entry.metadata.skip;
      if (entry is Group) {
        walk(entry, left);
      } else if (left) {
        skipped.add(entry.name);
      } else {
        tests++;
      }
    }
  }

  walk(all, all.metadata.skip);
  record.declared(by, tests, skipped);
}
