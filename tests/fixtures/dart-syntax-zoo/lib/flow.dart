/// Branches and loops, with and without braces.
library;

int braceless(bool a, bool b) {
  if (a) return 1; else if (b) return 2; else return 3;
}

int dangling(List<List<int?>> rows, [int? only]) {
  var n = 0;
  for (final row in rows)
    for (final cell in row)
      if (cell != only) n += cell ?? 100; else if (only != null) n--;
  return n;
}

List<String> empties(int? a) {
  final log = <String>[];
  if (a == 1) ; else log.add('else of an empty body');
  if (a == 1) { } else if (a == 0) { } else { log.add('neither'); }
  if (a case final b?) log.add('$b'); else ;
  {}
  ;
  return log;
}

List<String> jumps(int n, List<int> inner) {
  final log = <String>[];
  outer:
  for (var i = 0; i < n; i++) {
    if (i == 0) continue;
    for (final j in inner) {
      if (j == 2) continue outer;
      log.add('$i.$j');
      if (i == 3) break outer;
    }
    log.add('end $i');
  }
  block: {
    if (n > 4) break block;
    log.add('short');
  }
  return log;
}

int counted(int n) {
  var i = 0;
  for (; i < n; i++);
  do i--; while (i > 3 && i % 5 != 0);
  do { if (i < 0) break; i--; } while (true);
  while (true) { if (++i > 2) break; }
  for (;;) { if (--i < 1) break; }
  for (var j = 0, k = 5; k > n; k--, j++) i += k * j;
  var twice = 0;
  for (twice = 1; twice < 2; twice++) { i++; }
  while (i > 10) i -= 10;
  return i;
}

List<int> over(Iterable<(int, String)> pairs, {Iterable<int>? more}) {
  final seen = <int>[];
  for (final (number, text) in pairs) seen.add(number + text.length);
  for (var (number, _) in pairs) { number++; seen.add(number); }
  int each;
  for (each in more ?? const <int>[]) { seen.add(each); }
  for (final int each in more ?? const []) seen.add(-each);
  return seen;
}

int within(int n) {
  int factorial(int n) => n > 1 ? n * factorial(n - 1) : 1;
  bool even(int n) { if (n.isEven) return true; return false; }
  late final int half = n ~/ 2;
  return even(n) ? half : factorial(n);
}
