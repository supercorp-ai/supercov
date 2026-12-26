/// Values that choose, fall back, assign and ask.
library;

List<Object?> fallbacks(int? given, Map<String, Map<String, int>?> options) => [
      given ?? 'none',
      options['a']?['b'] ?? given ?? 'last',
      options['x'] ?? (given != null ? 'set' : 'unset'),
      1 + (given ?? 2),
      (given ?? 3).clamp(0, 10),
      7.remainder(given ?? 4),
      given?.isEven ?? false,
      ...?options['a']?.values,
      ...given == null ? const [] : [given],
      if (given != null) given + 1 else if (options.isEmpty) 'empty' else 'some',
      for (final key in options.keys) if (key != 'a') key,
      for (var i = 0; i < (given ?? 0); i++) i,
      ?given,
      if (given case final int g when g > 1) g else 'small',
    ];

Map<String, int> mapped(int? given, {required bool twice}) => {
      if (given != null) 'given': given else 'none': 0,
      if (twice) ...{'twice': (given ?? 1) * 2},
      'n': ?given,
      for (final key in ['a', 'b'].take(given ?? 0)) key: key.length,
    };

class Cache {
  final Map<String, int> kept = {};
  int? last;
  static int? shared;
  int of(String key, int Function() make) => kept[key] ??= last = make();
  int once(int value) {
    last ??= value;
    shared ??= last! + 1;
    return last! + shared!;
  }
  Cache fill(int? by) => this..last ??= by..kept['z'] ??= 26;
}

int filled(int? x, int y) { x ??= y; return x + 1; }

num grown(num? x, int y) { x ??= y; x += x > 1 ? 1 : 0.5; return x; }

int stepped(List<int?> of) {
  var n = 1;
  n += of[0] ??= 4;
  n = n * (of[1] ??= 5) - (of.last ?? 0);
  return n;
}

List<Object?> decided(bool a, bool b, bool c) {
  final said = <Object?>[];
  if ((a || b) && c) said.add('if');
  said.add(!(a && !(b || !c)) ? 'no' : 'yes');
  said.add('${a ^ b} ${a & b} ${a | b}');
  final d = a && b || c;
  said.add(d);
  var loop = a;
  while (loop && (b || c)) { said.add('while'); loop = false; }
  if (a) if (b && c) said.add('both'); else said.add('dangling');
  said.addAll([if ((a || b) && c) 'most' else 'few', b == (a && c), (a, b || c)]);
  assert(said.isNotEmpty && said.length < 100, 'never');
  return said;
}

bool both(bool a, bool b, bool c, bool d) => (a || b) && (c || d);

String narrowed(bool a, bool b, bool c, bool d) => !(a && b) && (c && !d || b) ? 'one' : 'none';

bool nested(List<int> of, bool b) => of.any((n) => n > 1 && n < 3) && b || of.isEmpty;

String written(Map<String, Object?> o, String? x) => 'in ${o['k']} ${o[x ?? 'k']}'
    " and ${x == null ? 'z' : "${x.isEmpty ? '-' : x}"}"
    '''

  lines ${o.length > 1 ? 'many' : 'one'} $x
'''
    r'as ${it} is';

String checked(int x) {
  try { assert(x > 3 && x < 5, 'not $x'); return 'held'; } on AssertionError catch (error) { return '${error.message}'; }
}

int calls = 0;
late final int costly = ++calls;

int Function(int) adder(int by) => (n) => n + by;

Iterable<int> filtered(Iterable<int> of, {bool Function(int)? test}) => of.where(test ?? ((each) => each > 1 && each < 4));

T picked<T>(bool first, T a, T b) => first ? a : b;
final int Function(bool, int, int) pickInt = picked<int>;

int arithmetic(int? a, double? b) {
  final int sum = 1 + (a ?? 2) * 3 - (a ?? 4) % 3;
  final double product = (b ?? 1.5) * 2 + sum;
  var shifted = sum << (a ?? 1);
  shifted |= a ?? 8;
  shifted ~/= a?.abs() ?? 3;
  return product > 30 || -shifted < -20 ? -sum : ~shifted;
}

/// A variable that may be null is known not to be, once it is given something
/// that is not.
int keptAnyway(List<int>? kept, List<int>? other) {
  List<int>? one;
  one = kept ??= [1];
  one.add(2);
  final two = other ?? (kept ??= [3]);
  List<int>? three = (other ??= [4])..add(5);
  three.add(6);
  num four = 0.5;
  if (four is int) return 0;
  four = kept.firstOrNull ?? 7;
  return one.length + two.length + three.length + (four.isEven ? 100 : 200);
}
