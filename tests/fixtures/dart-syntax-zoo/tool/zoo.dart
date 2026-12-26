/// Drives each construct both ways, and prints what it gives.
import 'dart:async';

import 'package:zoo/cases.dart';
import 'package:zoo/chains.dart';
import 'package:zoo/classes.dart';
import 'package:zoo/failures.dart';
import 'package:zoo/flow.dart';
import 'package:zoo/known.dart' hide given;
import 'package:zoo/known.dart' as known;
import 'package:zoo/library.dart';
import 'package:zoo/limits.dart';
import 'package:zoo/newest.dart';
import 'package:zoo/older.dart' as older;
import 'package:zoo/streams.dart' hide summed, known;
import 'package:zoo/streams.dart' as streams;
import 'package:zoo/values.dart';

void say(String what, List<Object?> results) => print('$what $results');

/// What a call threw, by its text.
String refused(void Function() call) {
  try { call(); } catch (error) { return '$error'; }
  return 'not refused';
}

const both_ = [true, false];

Future<void> main() async {
  say('braceless', [braceless(true, false), braceless(false, true), braceless(false, false)]);
  say('dangling', [dangling([[1, 2], [], [3]]), dangling([[1, 2]], 2), dangling([[null]]), dangling([[null]], 2), dangling([])]);
  say('empties', [empties(1), empties(0), empties(null)]);
  say('jumps', [jumps(0, []), jumps(2, []), jumps(5, [1, 2]), jumps(3, [1])]);
  say('counted', [counted(0), counted(8)]);
  say('over', [over([]), over([(1, 'a')], more: [5])]);
  say('within', [within(5), within(6)]);

  const values = [1, 2, 15, 25, 3, 4, 5, 'abc', null, [1, 2, 1], [1, 2], {'k': 9}, (1, b: 2), Duration(days: 2), true, 2.5];
  say('switched', [for (final value in values) switched(value)]);
  say('shapes', [for (final shape in const [Square(2), Circle(1), Circle(10)]) '${drawn(shape)} ${area(shape)}']);
  say('suits', [for (final suit in Suit.values) '${letters(suit)} ${suit.red}', Suit.of('H'), Suit.of('?')]);
  say('bits', [bits(true), bits(false)]);
  say('sized', [for (final value in [5, 1, 50, 100, null, '', [], [1], [1, 2], [1, 2, 3], 1.5, 0.5, (1, 1), (1, 2), true, false, {'k': 1}]) sized(value), refused(() => sized(2.5))]);
  say('temperature', [for (final t in [-1, 5, 37, double.nan, 20]) temperature(t)]);
  say('taken', [
    taken((2, name: 'n'), {'user': {'name': 'x', 'age': 20}}),
    taken((1, name: 'n'), {'user': {'name': 'x', 'age': 2}}),
    taken((9, name: 'n'), null),
    taken((1, name: 'n'), 3), taken((1, name: 'n'), 'x'), taken((1, name: ''), 'y'), taken((1, name: 'n'), 'z'),
  ]);

  say('fallbacks', [fallbacks(null, {}), fallbacks(1, {'a': {'b': 2}, 'x': {}}), fallbacks(5, {'a': null, 'y': null}), fallbacks(null, {'a': {}})]);
  say('mapped', [mapped(null, twice: false), mapped(2, twice: true), mapped(null, twice: true)]);
  final cache = Cache();
  say('cache', [cache.of('a', () => 1), cache.of('a', () => 2), cache.once(5), Cache().once(5), cache.fill(3).kept, Cache().fill(null).last]);
  say('filled', [filled(null, 1), filled(2, 1), grown(null, 1), grown(2, 1), stepped([null, null]), stepped([1, 2, null]), keptAnyway(null, null, null), keptAnyway([1], [2], null), keptAnyway(null, null, [3])]);
  for (final a in both_) for (final b in both_) for (final c in both_) say('decided', decided(a, b, c));
  say('both', [for (final a in both_) for (final b in both_) for (final c in both_) for (final d in both_) '${both(a, b, c, d)} ${narrowed(a, b, c, d)}']);
  say('nested', [nested([1, 2, 3], true), nested([1, 2], false), nested([3], true), nested([], true)]);
  say('written', [written({'k': 'v'}, null), written({'k': 'v', 'z': 'w'}, 'z'), written({'k': 'v'}, '')]);
  say('checked', [checked(4), checked(1), checked(9)]);
  say('costly', [costly, costly, calls]);
  say('functions', [adder(1)(2), filtered([1, 2, 3, 4]).toList(), filtered([1, 2], test: (n) => n < 2).toList(), pickInt(true, 1, 2), picked(false, 'a', 'b')]);
  say('arithmetic', [arithmetic(null, null), arithmetic(3, 20.5), arithmetic(4, null)]);

  Node node(int size) => switch (size) { 1 => Node(1), 2 => Node(1, Node(2)), 3 => Node(1, Node(2, Node(3))..tags = [4]), _ => Node(1, Node(2, Node(3)..tags = [7])..tags = [4, 9])..tags = [5] };
  say('chained', [chained(null), chained(node(1)), chained(node(3)), chained(node(4)), chained(Node(1))]);
  say('no tags', [refused(() => chained(node(2)))]);
  say('changed', [changed(null, 1), changed(node(1), null), changed(node(2), 4), changed(node(4), null), changed(Node(1), null), changed(node(4), 7)]);
  say('again', [again(null), again(node(1)), again(node(2))]);
  say('leaf', [Leaf(2)(3), (Leaf(2)..next = node(1))(3), (node(4)..[0] = 6)[0]]);

  say('length', [lengthOf('abc'), lengthOf(''), lengthOf([1]), lengthOf(null)]);
  say('first', [firstOf([3]), firstOf([]), refused(() => firstOf(null))]);
  say('sure', [sure(null), sure(-1), sure(1)]);
  say('settled', [settled(true, false), settled(false, true), refused(() => settled(false, false))]);
  say('lowered', [lowered(null), lowered(2), lowered(9)]);
  say('or else', [orElse(1, null), orElse(1, 2), refused(() => orElse(null, 1)), known.given(null, 1), known.given(5, 1)]);
  say('rounded', [rounded(1.6), rounded(-1), rounded('a')]);
  say('stored', [stored(null), stored(1), stored(2)]);
  say('polled', [polled([null, 1]), polled([2])]);
  say('lazily', [lazily(true), lazily(false)]);
  say('stays', [stays(null), stays(1), stays(3), stays(5)]);
  say('held', [for (final x in [null, 1, 3]) '${Held(x).twice} ${Held(x).more} ${Held(x).told} ${Held(x).chained}']);
  say('whole', [whole(5, null), whole(5, 6)]);
  say('dynamically', [dynamically('abc'), dynamically(null), dynamically(1), refused(() => dynamically(true))]);

  say('attempted', [for (final how in ['state', 'format', 'text', 'return', 'fine']) attempted(how)]);
  say('leaving', [leaving([]), leaving(['skip', 'a', 'fail', 'stop', 'b'])]);
  say('rethrown', [rethrown(0), rethrown(1), rethrown(2)]);
  say('bottomless', [bottomless(3)]);
  nothing(1); nothing(0); nothing(2);
  say('finished', [finished(true), finished(false)]);
  say('accepted', [accepted(1), refused(() => accepted(null)), asserted(1), refused(() => asserted('a'))]);

  say('numbers', [numbers(0).toList(), numbers(1).toList(), numbers(3).toList(), numbers(3).first]);
  say('ticks', [await ticks(0).toList(), await ticks(3).toList(), await streams.summed(ticks(0)), await streams.summed(ticks(3)), await streams.summed(ticks(3), stop: 2)]);
  for (final a in both_) for (final b in both_) for (final c in both_) say('awaited', [await awaited(Future.value(a), () async => b, c)]);
  say('futures', [await streams.known(null), await streams.known(3), await streams.known(Future.value(3)), await streams.known(Future.value(1))]);
  say('late', [await late(() async => 1), await late(() async => throw StateError('gone'))]);
  say('several', [await several([]), await several([Future.value(1), Future.value(2)])]);
  say('at once', [await atOnce()]);

  final cat = Animal.of('cat') as Cat, bird = Animal.of('bird') as Bird;
  cat.heard = 'psst'; cat.heard = '';
  say('animals', [cat, bird, Animal.pet(), Bird.small, cat.speak(), (cat..purring = true).speak(), bird.speak(2), bird.speak(0), refused(() => Animal.of('dog'))].map((each) => each is Function ? 'a constructor' : each).toList());
  final flock = bird + Bird.big('x', wings: 3);
  say('birds', [flock, flock.sound, flock == bird, flock == Bird.big('y', wings: 5), flock == cat, flock.hashCode, Animal.count, refused(() => Bird.big('', wings: 1))]);
  final counter = Counter.one;
  say('counter', [counter(), counter(2), (counter..n = -5).n, counter.text, counter.text, Counter.twice(4), Deaf().n, Deaf().elsewhere(), Empty() == Empty()]);
  say('words', ['ABC'.shouted, 'abc'.shouted, ''.shouted, 'a'.twice(), 'a'.twice(by: '-'), ~'abcd', summed([1, 2])]);
  say('meters', [Meters.of('2.5'), Meters.of('x'), Meters.zero(), (Meters(999) + Meters(2)).far, Meters(1).far]);
  say('made', [made(() => 1), made(() => 'a', twice: true)]);

  for (final a in both_) for (final b in both_) for (final c in both_) say('older', [older.all(a, b, c), older.any(a, b, c)]);
  final tree = older.Tree(true, true, older.Tree(false, true, older.Tree(false, false)));
  say('trees', [older.depth(null), older.depth(tree), older.depth(older.Tree(true, false)), older.tags(null), older.tags(older.Tree(true, true)), older.tags(tree), older.tagged(tree.inner!, 1), older.tagged(tree.inner!, 2), older.tags(tree)]);
  say('sides', [older.sides([]), older.sides([true, false]), older.sides([true, false, true]), older.sides([false, true]), older.sides([false, true, false])]);

  say('points', [Point(3, 1).far, Point(1, 30).far, Point(10, 0).far, Point.origin().x, Point.clone(Point(5, 6)).y, Point.swapped]);
  say('newest', [const Size(2).h, Size(1, 2).w, Named(a: 1).sum, Named(a: 1, b: 2).sum, Hidden(x: 5).sum, Hidden(x: 1, y: 3).sum, Id(3).odd, Id(-3).odd, Id(2).odd, Level.low.heavy, Level.high.heavy]);
  say('library', [named(true), named(false), named(null), await loaded(1), await loaded(-1)]);
  say('limits', [Settled(2).c, const Settled(1).c, Settled(1, 5).c, wide(List.filled(25, true)), wide(List.filled(25, false))]);
}
