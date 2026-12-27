import 'dart:io';
import 'dart:isolate';

import 'package:shop/greeting.dart';
import 'package:shop/shapes.dart';
import 'package:test/test.dart';

void main() {
  test('a program of the project', () async {
    final done = await Process.run(
      Platform.resolvedExecutable,
      ['run', 'bin/greet.dart', 'Ada', '--loud'],
    );
    expect(done.stdout, contains('HELLO, ADA'));
  });

  test('an isolate', () async {
    expect(await Isolate.run(() => Shapes.size(-1)), 'negative');
  });

  test('a server', () async {
    final server = spawnHybridUri('server/negative.dart', message: 1);
    expect(Shapes.size(await server.stream.first as int), 'negative');
  });

  test('here', () => expect(fibonacci(5), 5));
}
