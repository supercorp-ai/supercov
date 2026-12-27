import 'package:shop/shapes.dart';
import 'package:test/test.dart';

void main() {
  for (final (value, expected) in [(1, true), (0, false), (9, false)]) {
    test('$value', () => expect(within(1, value, 9), expected));
  }
}
