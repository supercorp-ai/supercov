int classify(int a, int b, bool flag) {
  int result;
  if (a > b) result = 1; else if (a == b) result = 0; else result = -1;
  if (flag) if (a > 0) result += 10; else result += 20;
  if (a > 0 && b > 0 || flag) {
    result += 100;
  }
  if (!(a > 5 && b > 5)) result += 1000;
  return result;
}

int loops(int n) {
  var total = 0;
  for (var i = 0; i < n; i++) total += i;
  for (var i = 0, j = n; i < j && total < 1000; i++, j--) {
    total += j - i;
  }
  var k = 0;
  while (k < n) {
    k++;
    if (k == 2) continue;
    if (k == 5) break;
    total++;
  }
  do {
    total--;
  } while (total > 50 || total == 7);
  outer:
  for (final x in List.generate(n, (i) => i)) {
    for (final y in [1, 2, 3]) {
      if (x * y == 4) continue outer;
      if (x * y == 6) break outer;
      total += x * y;
    }
  }
  for (;;) {
    if (total > 0) break;
    total++;
  }
  while (true) {
    if (total % 2 == 0) return total;
    total++;
  }
}

String labelled(int start) {
  final seen = StringBuffer();
  switch (start) {
    first:
    case 1:
      seen.write('1');
      continue second;
    second:
    case 2:
      seen.write('2');
    case 3:
      seen.write('3');
      continue first;
    case 4:
    default:
      seen.write('d');
  }
  return '$seen';
}

int guarded(String text) {
  try {
    return int.parse(text);
  } on FormatException catch (error, stack) {
    if (text.isEmpty) rethrow;
    return stack.toString().isEmpty ? -2 : -error.source.toString().length;
  } catch (_) {
  } finally {
    text.length;
  }
  return 0;
}

List<int> collect(bool more, List<int>? extra, int? maybe) => [
      1,
      if (more) 2 else ...[3, 4],
      if (extra != null) ...extra,
      ...?extra,
      for (final x in [1, 2, 3])
        if (x.isOdd && more || x == 2) x * 10,
      ?maybe,
      for (var i = 0; i < 2; i++) i,
    ];

Map<String, int> counts(Iterable<String> words, {bool upper = false}) {
  final out = {for (final word in words) upper ? word.toUpperCase() : word: word.length, if (upper) 'UPPER': 1};
  out['all'] ??= words.length;
  out['all'] ??= throw StateError('no');
  return out;
}

(int, String) pair(bool left) => left ? (1, 'left') : (2, 'right');

int unpack() {
  final (a, b) = pair(true);
  var (c, d) = pair(false);
  (c, d) = (d.length, b);
  assert(() {
    c += 1;
    return a == 1 && b.isNotEmpty || c > 0;
  }());
  assert(a > 0 && b.length > 1, 'message ${a + c}');
  return a + c;
}

int fibonacci(int n) => n < 2 ? n : fibonacci(n - 1) + fibonacci(n - 2);
void nothing() => fibonacci(1);
Never explode(String why) => throw StateError(why);
int? depth(int n) => n > 0 && (depth(n - 1) ?? 0) >= 0 || n < -3 ? n : null;
