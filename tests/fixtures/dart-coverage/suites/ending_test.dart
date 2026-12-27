import 'dart:io';

import 'package:shop/shapes.dart';
import 'package:test/test.dart';

void main() {
  test('passes', () => expect(Shapes.size(0), 'empty'));
  test('ends the process', () {
    Shapes.size(-1);
    exit(3);
  });
  test('never runs', () => expect(Shapes.size(9), 'large'));
}
