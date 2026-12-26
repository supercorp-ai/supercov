@TestOn('vm')
library;

import 'package:fixture/fixture.dart';
import 'package:test/test.dart';

void main() => group('arrow main', () {
      late Counter counter;
      setUp(() => counter = Counter());
      tearDown(() => counter.add(1));
      test('adds', () {
        counter.add(2);
        expect(counter.count, 2);
      });
      test('skipped', () => expect(slow(3), 5), skip: 'not now');
      test('retried', () => expect(++_tries, 2), retry: 2);
    });

int _tries = 0;
