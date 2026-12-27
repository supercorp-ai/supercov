/// Generators, futures and streams.
library;

import 'dart:async';

Iterable<int> numbers(int n) sync* {
  try {
    for (var i = 0; i < n; i++) yield i * 2;
    if (n == 0) return;
    yield* n > 1 ? [n] : const [];
  } finally { print('over'); }
}

Stream<int> ticks(int n) async* {
  for (var i = 0; i < n; i++) {
    await null;
    if (i == 1) continue;
    yield i;
  }
  if (n > 2) yield* Stream.value(-1);
}

Future<int> summed(Stream<int> of, {int? stop}) async {
  var sum = 0;
  await for (final each in of) { if (each == stop) break; sum += each; }
  return sum;
}

Future<String> awaited(Future<bool> a, Future<bool> Function() b, bool c) async {
  if ((await a || await b()) && c) return 'yes';
  return await a ? 'a' : await b() ? 'b' : 'none';
}

Future<int> known(FutureOr<int?> given) async {
  final x = await given ?? 0;
  if (given is Future<int?> && x > 1) return x + (await given)!;
  return x;
}

Future<String> late(Future<int> Function() ask) async {
  try { return 'got ${await ask()}'; } on StateError catch (error) { return error.message; } finally { await null; }
}

Future<List<int>> several(List<Future<int>> of) async => [for (final each in of) await each, if (of.isNotEmpty) ...await Future.wait(of)];

/// Two at once, whose decisions are each their own.
Future<List<bool>> atOnce() async {
  Future<bool> asked(bool now, int after) => Future.delayed(Duration(milliseconds: after), () => now);
  Future<bool> both(bool a, bool b, bool c, int after) async => (await asked(a, after) || await asked(b, after)) && await asked(c, after);
  return Future.wait([both(true, false, true, 5), both(false, true, false, 2), both(false, false, true, 1), both(false, true, true, 3)]);
}
