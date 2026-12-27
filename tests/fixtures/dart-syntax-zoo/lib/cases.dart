/// `switch`, `case` and patterns.
library;

enum Suit {
  hearts('H'),
  spades('S');

  const Suit(this.letter);
  final String letter;
  bool get red => this == hearts;
  static Suit? of(String letter) => values.where((suit) => suit.letter == letter).firstOrNull;
}

String switched(Object? x) {
  var s = '';
  switch (x) {
    case 1:
    case 2:
      s += 'a';
    case int n when n > 10 && n < 20:
      s += 'teen';
      break;
    again:
    case 3:
      s += 'b';
    case 4: {
      s += 'c';
      return s;
    }
    case 5:
      s += 'e';
      continue again;
    case String(length: > 2 && < 5) || null:
      s += 'text';
    case [final int first, ..., final int last] when first == last:
      s += 'ends';
    case {'k': final v}:
      s += '$v';
    case (final int a, b: final int b):
      s += '${a + b}';
    case Duration(:final inDays, inHours: >= 24):
      s += '$inDays';
    case bool():
  }
  switch (x) { case int() when x > 2 && x < 4: s += '!'; break; case 5: }
  switch (x) { default: s += '.'; }
  switch (x) { }
  return s;
}

sealed class Shape { const Shape(); }
class Square extends Shape { const Square(this.side); final double side; }
class Circle extends Shape { const Circle(this.radius); final double radius; }

String drawn(Shape shape) {
  switch (shape) {
    case Square(): return 'square';
    case Circle(:final radius) when radius > 9: return 'moon';
    case Circle(:final radius): return 'circle $radius';
  }
}

double area(Shape shape) => switch (shape) { Square(:final side) => side * side, Circle(:final radius) => 3 * radius * radius };

int letters(Suit suit) { switch (suit) { case .hearts: return 6; case Suit.spades: return 7; } }

int bits(bool on) { switch (on) { case true: return 1; case false: return 0; } }

String sized(Object? v) => switch (v) {
  int n when n > 3 && n < 10 || n == 100 => 'big',
  int() => 'int ${v + 1}',
  null || '' => 'nothing',
  [] => 'empty',
  [_] || [_, _] => 'few',
  [final first, ...final rest] => '$first and ${rest.length}',
  double d when d < 2.5 => d > 1 ? 'between' : 'low',
  (final a, final b) when a == b => 'same',
  (_, _) => 'pair',
  final bool b => b ? 'yes' : 'no',
  {'k': final k?} => '$k',
  _ => throw ArgumentError.value(v),
};

String temperature(num t) => switch (t) { < 0 => 'frost', >= 0 && < 10.5 => 'cold', == 37 => 'body', _ when t.isNaN => 'none', _ => 'warm' };

List<Object?> taken((int, {String name}) record, Object? json) {
  final (number, :name) = record;
  var (a, b) = (number > 1 ? 'many' : 'one', name);
  (a, b) = (b, a);
  final [first, ..., last] = [number, 5, 6, number * 2];
  if (json case {'user': {'name': final String n, 'age': final int age}} when age >= 18) return [a, b, n, first + last];
  if (json case int() || double()) {
    return [json];
  } else if (json case final String s) {
    return [s, if (s case 'x' || 'y' when a.isNotEmpty) 'xy' else 'other', if (s case 'z') 'zed'];
  }
  final {'x': x as int?} = {'x': number > 5 ? null : number};
  return [a, b, x];
}
