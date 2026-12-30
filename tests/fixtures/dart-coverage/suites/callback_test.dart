import 'dart:async';

import 'package:shop/shapes.dart';
import 'package:test/test.dart';

void main() {
  late void Function() callback;
  test('registers', () {
    callback = Zone.current.bindCallback(() {
      Shapes.size(-1);
      Shapes.classify(true, false, true);
      Shapes.kind(1);
      Shapes.size(0);
      Shapes.classify(false, false, false);
    });
  });
  test('invokes', () {
    Shapes.size(-1);
    Shapes.classify(true, false, true);
    callback();
    Shapes.size(0);
    Shapes.classify(false, false, false);
    Shapes.kind([]);
  });
}
