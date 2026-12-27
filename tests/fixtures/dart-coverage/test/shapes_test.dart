import 'package:shop/shapes.dart';
import 'package:test/test.dart';

void main() {
  const shapes = Shapes({});
  late List<String?> names;

  setUpAll(() => names = ['ada', null, '']);

  group('classify', () {
    test('both', () => expect(Shapes.classify(true, true, false), 'yes'));
    test('only the first', () => expect(Shapes.classify(true, false, false), 'no'));
    test('neither', () => expect(Shapes.classify(false, true, true), 'no'));
  });

  test('sizes', () {
    // Half of a character, as a test of text may say when it fails.
    expect(Shapes.size(0), 'empty', reason: '\ud83d');
    expect(Shapes.size(9), 'large');
  });

  test('kinds', () {
    expect(Shapes.kind(1), 'number');
    expect(Shapes.kind('a'), 'text or flag');
    expect(Shapes.kind(1.5), 'other');
  });

  test('totals', () => expect(total([1, 2]), 6), tags: 'slow');

  test('lengths', () {
    expect(Shapes({}).length('four'), 4);
    expect(() => shapes.length('four'), throwsUnsupportedError);
  });

  test('work that is done, and work that is not', () async {
    expect(await Shapes.safely(() async => 'done'), 'done');
    expect(
      await Shapes.safely(() async {
        await Future<void>.delayed(Duration.zero);
        throw const FormatException();
      }),
      'invalid',
    );
  });

  test('initials', () => expect(Shapes.initials(names), ['a', '-', '-']));

  test('seasons', () {
    expect(Shapes.season(1), 'winter');
    expect(Shapes.season(4), 'spring');
    expect(Shapes.season(7), 'Other');
  });
}
