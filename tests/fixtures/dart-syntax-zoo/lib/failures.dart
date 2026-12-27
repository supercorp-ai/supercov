/// Every way out of a `try`.
library;

List<String> attempted(String how) {
  final log = <String>[];
  try {
    if (how == 'state') throw StateError('state');
    if (how == 'format') throw const FormatException('format');
    if (how == 'text') throw 'text';
    if (how == 'return') return ['returned'];
    log.add('through');
  } on StateError catch (error) {
    log.add(error.message);
  } on FormatException {
    log.add('format');
  } catch (error, trace) {
    log.add('$error ${trace.toString().isEmpty}');
  } finally {
    log.add('finally');
  }
  return log;
}

List<String> leaving(List<String> rows) {
  final log = <String>[];
  for (final row in rows) {
    try {
      if (row == 'skip') continue;
      if (row == 'stop') break;
      if (row == 'fail') throw row;
      log.add(row);
    } catch (_) { log.add('caught'); }
  }
  return log..add('end');
}

String rethrown(int deep) {
  try {
    try { if (deep > 0) throw 'inner'; return 'quiet'; } catch (_) { if (deep > 1) rethrow; return 'handled'; }
  } catch (error) {
    return '$error';
  }
}

int bottomless(int n) {
  try { return n > 0 ? bottomless(n - 1) + 1 : throw 'bottom'; } catch (_) { return 0; } finally { if (n == 2) print('two'); }
}

void nothing(int x) {
  try { if (x == 1) { return; } if (x != 0) throw 'refused'; print('through'); } catch (error) { print(error); }
}

String finished(bool fails) {
  final log = StringBuffer();
  try { try { log.write('a'); if (fails) throw 'b'; } finally { log.write('c'); } log.write('d'); } on String { log.write('e'); }
  return '$log';
}

Never refuse(String why) => throw ArgumentError(why);

int accepted(int? x) => x ?? refuse('none');

int asserted(Object? x) { if (x is! int) refuse('no int'); return x + 1; }
