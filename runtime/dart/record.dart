/// Where the record goes: a file of each isolate's own.
library supercov.record;

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
import 'dart:math';
import 'dart:typed_data';

import 'settings.dart';

/// Isolates that share their constants share a program: those a test starts
/// and the test's own.
class _Program {
  const _Program();
}

RandomAccessFile? _file;
bool _refused = false;

/// `dart test` runs in an isolate of its own, and may use the package under
/// test itself, as it does `package:async`. This is where its program is, in
/// the package or compiled.
final bool harness = RegExp(
  r'(/test-[^/]+/bin/test\.dart|/bin/test/(bin/test\.dart|test\.dart-[^/]+)\.snapshot)$',
).hasMatch(Platform.script.path);

/// Writes at once: nothing says when a program ends.
void put(Uint8List frames) {
  if (_refused) return;
  try {
    (_file ??= Zone.root.run<RandomAccessFile>(_open)).writeFromSync(frames);
  } on FileSystemException {
    // The tests are the project's, and go on.
    _refused = true;
  }
}

/// In the root zone, where no test has put files of its own in place of the
/// system's.
RandomAccessFile _open() {
  final time = DateTime.now().microsecondsSinceEpoch;
  final file = File('$evidence/$pid-$time-${Random().nextInt(1 << 31)}');
  final about = utf8.encode(Platform.script.toString());
  final head = ByteData(13)
    ..setUint8(0, 'P'.codeUnitAt(0))
    ..setUint32(1, 8 + about.length, Endian.little)
    ..setUint32(5, pid, Endian.little)
    ..setUint32(9, identityHashCode(const _Program()), Endian.little);
  return file.openSync(mode: FileMode.writeOnlyAppend)
    ..writeFromSync(head.buffer.asUint8List())
    ..writeFromSync(about);
}
