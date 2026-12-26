/// Code that compiles only because of what flow analysis learns.
int length(String? text) {
  if (text == null) return 0;
  return text.length;
}

int longest(String? a, String? b) {
  if (a != null && b != null) return a.length > b.length ? a.length : b.length;
  if (a == null || b == null && a.isEmpty) return b?.length ?? -1;
  return a.length;
}

int through(Object? value) {
  if (value is! String || value.isEmpty) {
    if (value is int && value > 3) return value;
    return -1;
  }
  return value.length;
}

String assigned(int n) {
  final String text;
  if (n > 0) {
    text = 'positive';
  } else if (n < 0 && n != -100) {
    text = 'negative';
  } else {
    throw ArgumentError();
  }
  late final int later;
  if (n == 1) later = 5;
  if (n == 1) return '$text$later';
  return text;
}

int whilePromoted(List<int?> values) {
  var i = 0;
  int? found;
  while (i < values.length && (found = values[i]) == null) {
    i++;
  }
  if (found == null) return -1;
  int? other = found > 0 ? found : null;
  while (other != null && other < 10) {
    other = other + 3;
  }
  return other ?? 0;
}

String ifCase(Object? json) {
  if (json case {'name': String name, 'age': int age} when age > 0 && name.isNotEmpty) {
    return '$name $age';
  } else if (json case [int a, int b]) {
    return '${a + b}';
  }
  final value = json;
  if (value case final String text? when text.length > 2) return text;
  return 'none';
}

class Node {
  Node(this._next, [this.value = 0]);
  final Node? _next;
  int value;
  int get depth => _next != null ? _next.depth + 1 : 0;
  int? get second => _next?._next?.value;
  bool same(Node? other) => other != null && other.value == value && (_next == null) == (other._next == null);
}

T pick<T extends Object>(T? first, T second) => first ?? second;
double asDouble(bool whole) => whole ? 1 : 1.5;
List<double> doubles(bool more) => [1, if (more) 2, more ? 3 : 4];
int Function(int) adder(int by) => (x) => x + by;
void Function(int) sink(List<int> into, bool on) => (x) => on && x > 0 ? into.add(x) : null;
