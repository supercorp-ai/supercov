/// Tells the record which test runs. Both `package:test` and `flutter_test`
/// are made of `package:test_api`, whose own hooks these are. Only test files
/// import this.
library supercov.attach;

import 'package:test_api/src/backend/declarer.dart';
import 'package:test_api/src/backend/invoker.dart';
import 'package:test_api/src/backend/live_test.dart';
import 'package:test_api/src/backend/state.dart';
import 'package:test_api/src/backend/test.dart';

import 'supercov.dart' as record;
import 'titles.dart';

export 'supercov.dart' show n;

/// Called first in a test file's `main`, so its hooks are the first to run
/// before a test and the last after it. Always true.
bool attach(String file) {
  final declarer = Declarer.current;
  // Without a runner around it, a test file has no hooks to give.
  if (declarer == null) return true;
  final by = record.attached(file);
  LiveTest? last;
  late final Map<Test, String> titles;
  declarer.setUp(() {
    final invoker = Invoker.current!;
    final test = invoker.liveTest;
    if (last == null) {
      final all = declarations(test.suite.group);
      titles = repeatedTitles(all.keys);
      if (record.alone) {
        final skipped = [
          for (final entry in all.entries)
            if (entry.value < 0) titles[entry.key] ?? entry.key.name,
        ];
        record.declared(by, all.length - skipped.length, skipped);
      }
    }
    // One that is tried again was listened to before.
    if (!identical(test, last)) test.onError.listen((_) => record.failed(invoker));
    last = test;
    record.begin(by, invoker, titles[test.test] ?? test.test.name, test.test.metadata.tags);
  });
  declarer.tearDown(() {
    final result = Invoker.current!.liveTest.state.result;
    final passed = result == Result.success;
    record.end(by, result == Result.skipped ? 2 : (passed ? 1 : 0));
  });
  return true;
}
