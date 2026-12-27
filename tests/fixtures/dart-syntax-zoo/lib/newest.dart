/// What the newest Dart brought.
library;

class Point(var int x, final int y) {
  this : assert(x >= 0) { if (x > y) swapped++; }
  static int swapped = 0;
  new origin() : this(0, 0);
  factory clone(Point other) => Point(other.x, other.y);
  int get far => x > 9 || y > 9 ? x + y : 0;
}

class const Size(final int w, [final int h = 1]);

class Named({required final int a, final int? b}) {
  int get sum => a + (b ?? 0);
}

class Hidden {
  Hidden({required this._x, this._y = 2});
  final int _x, _y;
  int get sum => _x > _y ? _x - _y : _x + _y;
}

extension type Id(int value) { bool get odd => value.isOdd && value > 0; }

enum Level(final int weight) {
  low(1),
  high(9);

  bool get heavy => weight > 5;
}
