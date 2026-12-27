/// What the compiler knows of a variable once it was looked at.
library;

int lengthOf(Object? x) {
  if (x is String && x.isNotEmpty) return x.length;
  if (x is! List) return -1;
  return x.length;
}

int firstOf(List<int>? of) {
  final list = of ?? (throw ArgumentError('none'));
  return list.isEmpty ? 0 : list.first;
}

int sure(int? x) {
  if (x == null || x < 0) return 0;
  return x + 1;
}

int settled(bool a, bool b) {
  final int y;
  if (a) { y = 1; } else if (b) { y = 2; } else { throw 'neither'; }
  return y;
}

int lowered(int? x) {
  while (x != null && x > 0) x = x > 5 ? null : x - 1;
  return x ?? -1;
}

int orElse(int? x, int? y) {
  x ?? (throw 'no x');
  y ??= x;
  return x + y;
}

int given(int? x, int y) { x ?? (x = y); return x + 1; }

int rounded(Object? x) {
  if (!(x is num && x > 0)) return 0;
  return x.round();
}

int stored(int? x) {
  final known = x != null && x > 1;
  if (known) return x;
  return 0;
}

int polled(List<int?> of) {
  int? x;
  var at = 0;
  do { x = of[at++]; } while (x == null);
  return x;
}

int lazily(bool a) { late final int y = a ? 1 : 2; return a ? y : y + 1; }

int stays(int? x) {
  int from(int n) => n + (x == null ? 0 : 1);
  return x == null ? from(1) : x > 3 || x == 1 ? from(x) : x;
}

class Held {
  Held(this._x);
  final int? _x;
  int get twice => _x != null ? _x * 2 : 0;
  int get more { if (_x == null) return 0; return _x + 1; }
  String get told {
    if (_x case final x? when x > 2) return 'big $x';
    return _x == null ? 'none' : 'small ${_x + 1}';
  }
  int get chained => (_x?.abs() ?? 0) + (_x ?? 1);
}

/// An `int` where one is asked for, though what is around it asks for a `num`.
int whole(int a, int? b) {
  final int c = a + (b ?? 1), d = a.clamp(0, b ?? 9);
  int? e = b;
  final int f = a - (e ??= 2);
  return c + d + f;
}

Object? dynamically(dynamic x) => (x is int ? x + 1 : x?.length) ?? 'null';
