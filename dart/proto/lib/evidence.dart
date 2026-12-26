import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

/// One test, or one stretch between tests, and the points it reached.
class Scope {
  Scope(this.file, this.name, this.kind, this.passed, this.micros, this.points);
  final String file;
  final String name;
  final String kind;
  final bool passed;
  final int micros;
  final Set<int> points;
}

class Evidence {
  final scopes = <Scope>[];
  final vectors = <int, Set<int>>{};

  /// Points reached in isolates and processes of their own.
  final alone = <int>{};
  final reached = <int>{};

  static Evidence read(String directory) {
    final evidence = Evidence();
    final spans = <(int pid, int began, int ended, Scope scope)>[];
    final orphans = <File>[];
    for (final file in Directory(directory).listSync().whereType<File>()) {
      if (file.path.endsWith('.txt')) {
        orphans.add(file);
        continue;
      }
      final bytes = file.readAsBytesSync();
      final length = ByteData.sublistView(bytes).getUint32(0, Endian.little);
      final header = jsonDecode(utf8.decode(Uint8List.sublistView(bytes, 4, 4 + length))) as Map<String, Object?>;
      final data = ByteData.sublistView(bytes, 4 + length);
      var at = 0;
      for (final row in (header['scopes'] as List).cast<Map<String, Object?>>()) {
        final count = row['points'] as int;
        final points = <int>{for (var i = 0; i < count; i++) data.getInt32(at + i * 4, Endian.little)};
        at += count * 4;
        final began = row['began'] as int, ended = row['ended'] as int;
        final scope = Scope(header['file'] as String, row['name'] as String, row['kind'] as String,
            row['passed'] as bool, ended - began, points);
        evidence.scopes.add(scope);
        evidence.reached.addAll(points);
        spans.add((header['pid'] as int, began, ended, scope));
        for (final vector in ((row['vectors'] ?? const []) as List).cast<List>()) {
          (evidence.vectors[vector[0] as int] ??= {}).addAll(vector.skip(1).cast<int>());
        }
      }
    }
    // Work in another isolate counts for every test of its process that was
    // running at the time.
    for (final file in orphans) {
      for (final line in file.readAsLinesSync()) {
        final parts = line.split(' ');
        if (parts.length != 3) continue;
        final owner = int.parse(parts[0]), id = int.parse(parts[1]), time = int.parse(parts[2]);
        evidence.alone.add(id);
        evidence.reached.add(id);
        for (final (pid, began, ended, scope) in spans) {
          if (pid == owner && scope.kind == 'test' && began <= time && time <= ended) scope.points.add(id);
        }
      }
    }
    return evidence;
  }
}
