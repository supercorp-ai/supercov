import 'dart:async';

import 'package:fixture/fixture.dart';
import 'package:test/test.dart';

void main() {
  final seven = whileLoading();
  setUpAll(() => loops(3));

  test('constants', () {
    expect(old(), 16);
    expect(old(1), 3);
    expect(const Point(1, 2) == Point.zero, isFalse);
    expect(const Point(3, 4).length, 5);
    expect(Point.cache, hasLength(1));
    expect(Shape.find(4), Shape.square);
    expect(Shape.find(9), isNull);
    expect(Shape.square.straight, isTrue);
    expect([null, 7, Shape.circle, 15, 42, 3, const Point(1, 2), const Point(5, 0), [1, 2], {'key': 1}, 99].map(describe), [
      'nothing', 'limit', 'shape', 'teen', 'teen', 'small', 'one-two', 'flat 5', 'list 1', 'map 1', 'other' //
    ]);
    expect([0, 1, 4, 5].map(size), ['none', 'few', 'some even', 'some']);
    expect(() => size(50), throwsArgumentError);
  });

  group('control', () {
    test('classify', () {
      expect(classify(3, 2, false), 1101);
      expect(classify(2, 3, true), 1109);
      expect(classify(6, 6, false), 100);
      expect(classify(-1, -1, true), 1120);
    });
    test('loops', () => expect([loops(0), loops(4), loops(12)], [2, 26, 62]));
    test('labelled', () => expect([1, 2, 3, 4, 5].map(labelled), ['12', '2', '312', 'd', 'd']));
    test('guarded', () {
      expect([guarded('12'), guarded('abc')], [12, -3]);
      expect(() => guarded(''), throwsFormatException);
    });
    test('collections', () {
      expect(collect(true, [7], 5), [1, 2, 7, 7, 10, 20, 30, 5, 0, 1]);
      expect(collect(false, null, null), [1, 3, 4, 20, 0, 1]);
      expect(counts(['a', 'bb'], upper: true), {'A': 1, 'BB': 2, 'UPPER': 1, 'all': 2});
      expect(unpack(), greaterThan(0));
    });
    test('recursion', () {
      expect(fibonacci(10), 55);
      expect(depth(3), 3);
      nothing();
      expect(() => explode('x'), throwsStateError);
    });
  });

  group('flow', () {
    test('null', () {
      expect([length(null), length('ab')], [0, 2]);
      expect([longest('a', 'bb'), longest(null, null), longest('a', null), longest(null, 'abc')], [2, -1, 1, 3]);
      expect([through('abc'), through(5), through(2), through('')], [3, 5, -1, -1]);
      expect([assigned(1), assigned(-1)], ['positive5', 'negative']);
      expect(whilePromoted([null, 4]), 10);
      expect(ifCase({'name': 'x', 'age': 3}), 'x 3');
      expect(ifCase([1, 2]), '3');
      expect(ifCase('long'), 'long');
      expect(ifCase(null), 'none');
      expect(Node(Node(Node(null, 3))).depth, 2);
      expect(Node(Node(Node(null, 3))).second, 3);
      expect(Node(null).same(Node(null)), isTrue);
      expect(pick(null, 3), 3);
      expect(asDouble(true), 1.0);
      expect(doubles(true), [1.0, 2.0, 3.0]);
      expect(adder(2)(3), 5);
      final into = <int>[];
      sink(into, true)(4);
      sink(into, false)(4);
      expect(into, [4]);
    });
    test('model', () async {
      expect(Square2(3).area(), 9);
      expect(Square2.unit().twice, 2);
      expect(Shape2.of('big').area(), 100);
      expect((Square2(2)..scale = 3).calls, 2);
      expect((Square2(2)..[1] = 3).calls, 4);
      expect(Square2(2).name, 'square 2');
      expect(Square2.made, 1);
      expect(Counter.from([1, 2, 2]).count, 3);
      expect('a b c'.words, 3);
      expect(Id.next(Id(4)).valid, isTrue);
      expect(Pair(2, 3).sum, 5);
      expect(const Fixed(4).doubled, 8);
      expect(level(9), Level.high);
      final part = InPart(items: [4, 5]);
      expect(part.total, 9);
      expect(await part.later(), 4);
      expect(part.toJson()['ready'], isTrue);
    });
  });

  group('async', () {
    test('streams', () async {
      expect(evens(5), [0, 2, 4, 100, 200]);
      expect(await sum(ticks(4)), 6);
      expect(await both(Future.value(true), Future.value(false)), isTrue);
    });
    test('loaded', () => expect(seven, 7));
    test('isolate', () async => expect(await heavy(4), 14));
    final late = <int>[];
    test('leaves a timer', () => detached(late));
    test('runs while the timer fires', () async {
      await Future<void>.delayed(const Duration(milliseconds: 60));
      expect(late, [1]);
    });
  });
}
