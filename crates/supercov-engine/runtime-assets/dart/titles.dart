import 'package:test_api/src/backend/group.dart';
import 'package:test_api/src/backend/test.dart';

/// Declaration order is independent of the order the runner chooses, filters
/// and retries. A skipped test keeps its place but is never run by a mutant.
Map<Test, int> declarations(Group root) {
  final tests = <Test, int>{};
  void walk(Group group, bool skip) {
    for (final entry in group.entries) {
      final left = skip || entry.metadata.skip;
      if (entry is Group) {
        walk(entry, left);
      } else if (entry is Test) {
        tests[entry] = left ? -1 : tests.length;
      }
    }
  }

  walk(root, root.metadata.skip);
  return tests;
}

/// Only repeated titles need a suffix. Reserve every literal title first,
/// including ones like "example [2]" that might be declared later.
Map<Test, String> repeatedTitles(Iterable<Test> tests) {
  final seen = <String>{};
  final next = <String, int>{};
  for (final test in tests) {
    if (!seen.add(test.name)) next[test.name] = 1;
  }
  if (next.isEmpty) return const {};
  final titles = <Test, String>{};
  for (final test in tests) {
    final name = test.name;
    final start = next[name];
    if (start == null) continue;
    var n = start;
    while (seen.contains('$name [$n]')) {
      n++;
    }
    titles[test] = '$name [$n]';
    next[name] = n + 1;
  }
  return titles;
}
