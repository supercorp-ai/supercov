/// Tells the record which test runs. Both `package:test` and `flutter_test`
/// are made of `package:test_api`, whose own hooks these are. Only test files
/// import this.
library supercov.attach;

import 'package:boolean_selector/boolean_selector.dart';
import 'package:test_api/src/backend/declarer.dart';
import 'package:test_api/src/backend/invoker.dart';
import 'package:test_api/src/backend/live_test.dart';
import 'package:test_api/src/backend/state.dart';
import 'package:test_api/src/backend/test.dart';

import 'settings.dart' show selectors;
import 'supercov.dart' as record;
import 'titles.dart';

export 'supercov.dart' show n;

/// The runner chooses tests in another isolate. Here we see every declaration,
/// including the ones it omitted. Filter on original names, before numbering,
/// and split a shard only once we know what remains in declaration order.
Iterable<MapEntry<Test, int>> _selected(String file, Map<Test, int> all) {
  if (selectors.isEmpty) return all.entries;
  final filters = <bool Function(Test)>[];
  final paths = <bool Function(Test)>[];
  int? shard;
  int? total;
  for (final selector in selectors) {
    final kind = selector.first;
    final value = selector.last;
    if (kind == 'name' || kind == 'plain-name') {
      final Pattern pattern = kind == 'name' ? RegExp(value) : value;
      filters.add((test) => test.name.contains(pattern));
    } else if (kind == 'file') {
      final uri = Uri.parse(value.replaceAll('\\', '/')).normalizePath();
      if (Uri.decodeComponent(uri.path) != file) continue;
      final full = uri.queryParameters['full-name'];
      final names = uri.queryParametersAll['name'] ?? const <String>[];
      final patterns = names.map((name) => RegExp(name)).toList();
      paths.add((test) => full == null
          ? patterns.every((pattern) => test.name.contains(pattern))
          : test.name == full);
    } else if (kind == 'shard-index') {
      shard = int.parse(value);
    } else if (kind == 'total-shards') {
      total = int.parse(value);
    } else {
      final tags = BooleanSelector.parse(value);
      filters.add((test) => tags.evaluate(test.metadata.tags.contains) == (kind == 'tags'));
    }
  }
  final selected = all.entries.where((entry) =>
      filters.every((f) => f(entry.key)) &&
      (paths.isEmpty || paths.any((f) => f(entry.key)))).toList();
  if (shard == null || total == null) return selected;
  final size = selected.length / total;
  return selected.getRange((size * shard).round(), (size * (shard + 1)).round());
}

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
      if (record.alone && all.containsValue(-1)) {
        final selected = _selected(file, all);
        final skipped = [
          for (final entry in selected)
            if (entry.value < 0) titles[entry.key] ?? entry.key.name,
        ];
        record.declared(by, selected.length - skipped.length, skipped);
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
