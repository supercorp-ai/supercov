import 'dart:math' as math;

const limit = 3 + 4;
const names = ['a', 'b', if (limit > 5) 'c'];
const table = {'x': 1, 'y': limit > 5 ? 2 : 3};

@Deprecated('use ${limit}')
int old([int value = limit * 2, String text = 'a' 'b']) => value + text.length;

class Point {
  const Point(this.x, this.y, {this.label = 'p' 'q'}) : assert(x >= 0 || y >= 0);
  const Point.origin() : this(0, 0);
  final int x;
  final int y;
  final String label;
  final int shift = limit > 5 ? 1 : 2;

  static const zero = Point(0, 0);
  static final cache = <String, Point>{'zero': const Point(0, 0), if (limit > 100) 'far': const Point(9, 9)};
  static final pattern = RegExp(r'^\d+$');

  double get length => math.sqrt(x * x + y * y);

  @override
  bool operator ==(Object other) =>
      identical(this, other) || other is Point && other.x == x && other.y == y;

  @override
  int get hashCode => Object.hash(x, y);
}

enum Shape {
  circle(1, 'round'),
  square(4, 'flat');

  const Shape(this.sides, this.note);
  final int sides;
  final String note;
  final weight = limit > 5 ? 1 : 2;
  bool get straight => sides > 1 && note.isNotEmpty;
  static Shape? find(int sides) {
    for (final shape in values) {
      if (shape.sides == sides) return shape;
    }
    return null;
  }
}

String describe(Object? value) {
  switch (value) {
    case null:
      return 'nothing';
    case limit:
      return 'limit';
    case Shape.circle:
    case Shape.square:
      return 'shape';
    case int n when n > 10 && n < 20 || n == 42:
      return 'teen';
    case int() && < 5:
      return 'small';
    case const Point(1, 2):
      return 'one-two';
    case Point(:final x, y: 0):
      return 'flat $x';
    case [final first, ...]:
      return 'list $first';
    case {'key': final inner}:
      return 'map $inner';
    default:
      return 'other';
  }
}

String size(int n) => switch (n) {
      0 => 'none',
      1 || 2 => 'few',
      > 2 && < 10 when n.isEven => 'some even',
      > 2 && < 10 => 'some',
      _ => throw ArgumentError.value(n),
    };
