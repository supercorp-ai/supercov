import 'dart:async';
import 'dart:isolate';

Iterable<int> evens(int n) sync* {
  for (var i = 0; i < n; i++) {
    if (i.isEven) yield i;
  }
  yield* [100, 200];
}

Stream<int> ticks(int n) async* {
  for (var i = 0; i < n; i++) {
    await Future<void>.delayed(Duration.zero);
    yield i;
  }
}

Future<int> sum(Stream<int> values) async {
  var total = 0;
  await for (final value in values) {
    if (value > 100) break;
    total += value;
  }
  return total;
}

Future<bool> both(Future<bool> a, Future<bool> b) async => await a && await b || await a;

Future<int> heavy(int n) => Isolate.run(() => slow(n));

int slow(int n) {
  var total = 0;
  for (var i = 0; i < n; i++) {
    total += i * i;
  }
  return total;
}

/// Leaves work running after the caller is done.
void detached(List<int> into) {
  Timer(const Duration(milliseconds: 20), () {
    into.add(1);
  });
}

int never() {
  return 5;
}

/// Called while the test file declares its tests, before any of them runs.
int whileLoading() {
  return 7;
}
