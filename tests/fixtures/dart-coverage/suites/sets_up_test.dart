import 'dart:async';

import 'package:shop/shapes.dart';
import 'package:test/test.dart';

final loaded = Shapes.size(9);

void main() {
  late StreamController<int> numbers;
  final seen = <String>[];

  setUpAll(() {
    numbers = StreamController.broadcast(sync: true);
    // What it starts goes on while the tests run, and is theirs.
    numbers.stream.listen((n) => seen.add(Shapes.size(n)));
    expect(Shapes.classify(true, false, true), 'yes');
  });
  tearDownAll(() async {
    await numbers.close();
    expect(Shapes.initials(['x']), ['x']);
  });

  test('of zero', () {
    numbers.add(0);
    expect(seen.last, 'empty');
  });
  test('of less', () {
    numbers.add(-1);
    expect(seen.last, 'negative');
  });
  test('of nothing', () => expect(loaded, 'large'));
}
