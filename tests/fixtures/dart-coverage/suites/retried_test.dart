import 'package:shop/shapes.dart';
import 'package:test/test.dart';

void main() {
  var attempts = 0;
  test('passes in the end', () {
    attempts++;
    expect(Shapes.size(attempts < 3 ? -1 : 0), 'empty');
  }, retry: 2);
  test('never passes', () => expect(Shapes.size(-1), 'empty'), retry: 1);
}
