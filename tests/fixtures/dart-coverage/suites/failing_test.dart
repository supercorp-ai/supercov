import 'package:shop/shapes.dart';
import 'package:test/test.dart';

void main() {
  test('passes', () => expect(Shapes.kind([]), 'list'));
  test('fails', () => expect(Shapes.size(-1), 'positive'));
  test('throws', () => Shapes.season(-1));
  test('is skipped', () => Shapes.size(3), skip: 'not today');
  test('skips itself', () {
    markTestSkipped('after all');
    Shapes.size(3);
  });
  group('later', () {
    test('is skipped with its group', () => Shapes.size(3));
  }, skip: true);
  test('fails once it is over', () {
    Future<void>.delayed(const Duration(milliseconds: 1), () => Shapes.season(-1));
  });
  test('waits', () => Future<void>.delayed(const Duration(milliseconds: 200)));
}
