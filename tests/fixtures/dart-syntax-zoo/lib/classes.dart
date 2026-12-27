/// Constructors and members.
library;

abstract class Animal {
  Animal(this.name, {int? legs, this.tame = false})
      : legs = legs ?? 4,
        assert(name != '' || tame, 'a name'),
        _heard = <String>[] {
    if (tame) _heard.add('tame');
  }
  Animal.wild(String name) : this(name, tame: false);
  factory Animal.of(String kind) => switch (kind) { 'cat' => Cat(), 'bird' => Bird.small(), _ => throw ArgumentError(kind) };
  factory Animal.pet() = Cat;

  final String name;
  final int legs;
  final bool tame;
  final List<String> _heard;
  static int count = 0;

  String get sound;
  set heard(String by) => _heard.add(by.isEmpty ? '?' : by);
  String speak([int times = 1]) {
    final said = StringBuffer();
    for (var i = 0; i < times; i++) said.write(sound);
    return '$said';
  }
  @override
  String toString() => '$name/$legs${tame ? '!' : ''}${_heard.isEmpty ? '' : _heard}';
}

mixin Purrs on Animal {
  bool purring = false;
  @override
  String speak([int times = 1]) => purring ? 'purr' : super.speak(times);
}

class Cat extends Animal with Purrs {
  Cat() : super('cat', tame: true);
  @override
  String get sound => 'meow';
}

class Bird extends Animal {
  Bird.small() : wings = 2, super.wild('bird');
  Bird.big(super.name, {super.legs = 2, required this.wings});
  final int wings;
  @override
  String get sound => wings > 2 ? 'TWEET' : 'tweet';
  Bird operator +(Bird other) => Bird.big(name + other.name, wings: wings + other.wings);
  @override
  bool operator ==(Object other) => other is Bird && other.wings == wings;
  @override
  int get hashCode => wings;
}

class Counter {
  Counter._(this._n);
  static final Counter one = Counter._(1);
  int _n;
  int get n => _n;
  set n(int to) { if (to < 0) return; _n = to; }
  int call([int by = 1]) => n += by;
  external int elsewhere();
  late final String text = 'n was $_n';
  static int Function(int) get twice => (n) => n * 2;
}

class Empty {}

class Deaf implements Counter {
  @override
  dynamic noSuchMethod(Invocation invocation) => invocation.isGetter ? 5 : 6;
}

extension Words on String {
  bool get shouted => isNotEmpty && this == toUpperCase();
  String twice({String by = ' '}) => '$this$by$this';
  int operator ~() => length;
}

extension on List<int> { int get sum => fold(0, (a, b) => a + b); }

int summed(List<int> of) => of.sum;

extension type const Meters(double value) implements double {
  Meters.of(String text) : value = double.tryParse(text) ?? -1;
  factory Meters.zero() => const Meters(0);
  bool get far => value > 1000;
  Meters operator +(Meters other) => Meters(value + other.value);
}

typedef Make<T> = T Function();
T made<T extends Object>(Make<T> make, {bool twice = false}) { if (twice) make(); return make(); }
