import 'package:counter/counter.dart';
import 'package:counter/main.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets('counts', (tester) async {
    await tester.pumpWidget(const App());
    await tester.tap(find.text('Add'));
    await tester.pump();
    expect(find.text('1'), findsOneWidget);
    expect(find.text('Reset'), findsNothing);
  });

  testWidgets('says when it is full', (tester) async {
    var full = 0;
    await tester.pumpWidget(
      MaterialApp(home: Material(child: Counter(limit: 1, onFull: () => full++))),
    );
    await tester.tap(find.text('Add'));
    await tester.pumpAndSettle();
    expect(find.text('That is all'), findsOneWidget);
    expect(full, 1);
  });

  test('has no limit of its own', () {
    expect(const Counter().limit, isNull);
  });
}
