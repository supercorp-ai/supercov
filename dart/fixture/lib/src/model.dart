import 'dart:async';

part 'model.g.dart';
part 'part_two.dart';

abstract class Shape2 {
  Shape2();
  factory Shape2.of(String kind) = Square2._of;
  double area();
  external int notHere();
}

class Square2 extends Shape2 {
  Square2(this.side) : assert(side > 0 && side < 1000), twice = side * 2, super();
  Square2._of(String kind) : side = kind == 'big' || kind == 'huge' ? 10 : 1, twice = 0;
  Square2.unit() : this(1);
  final double side;
  final double twice;
  int calls = 0;
  late final String name = 'square ${side.round()}';
  final List<void Function()> listeners = [];
  static int made = _start();
  static int _start() => 1;

  @override
  double area() {
    calls++;
    return side * side;
  }

  set scale(double by) => calls = by > 1 ? 2 : 1;
  int operator [](int index) => index;
  void operator []=(int index, int value) {
    calls = index + value;
  }
}

mixin Counting {
  int count = 0;
  final seen = <int>{};
  void add(int n) {
    if (seen.add(n)) count += n;
  }
}

class Counter with Counting {
  Counter();
  Counter.from(Iterable<int> all) {
    all.forEach(add);
  }
}

extension Words on String {
  int get words => trim().isEmpty ? 0 : trim().split(' ').length;
}

extension type Id(int value) {
  Id.next(Id last) : value = last.value + 1;
  bool get valid => value > 0 && value < 100;
}

class Pair(final int left, final int right) {
  final sum = left > 0 ? left + right : right;
  int get difference => left - right;
}

class const Fixed(final int value) {
  int get doubled => value * 2;
}

enum Level { low, high }

Level level(int n) => n > 5 ? .high : .low;
