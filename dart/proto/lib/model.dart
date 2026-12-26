/// What the instrumenter found in one file. Points are numbered from 0 in each
/// file; at run time a point is `file << 16 | point`.
class SourceMap {
  SourceMap(this.path, this.index);

  final String path;
  final int index;
  int points = 0;
  int masks = 0;
  String? skipped;

  final functions = <Function_>[];
  final statements = <Span>[];
  final branches = <Branch>[];
  final decisions = <Decision>[];

  /// Source ranges and the point that says whether they ran. The innermost
  /// range decides.
  final regions = <Span>[];

  /// For each line with code, the points of the innermost ranges on it. A line
  /// ran when one of them did, which is how the VM counts lines too.
  final lines = <int, List<int>>{};

  /// Things no probe can stand in, by kind.
  final unmeasured = <String, int>{};

  /// The points that say whether the code at [offset] ran: one of them did.
  List<int> pointsAt(int offset) {
    Span? best;
    for (final region in regions) {
      if (region.start <= offset && offset < region.end) {
        if (best == null || region.end - region.start <= best.end - best.start) best = region;
      }
    }
    return [?best?.point, ?best?.other];
  }

  Map<String, Object?> toJson() => {
        'path': path,
        'index': index,
        'points': points,
        if (skipped != null) 'skipped': skipped,
        'functions': [for (final f in functions) [f.name, f.line, f.point]],
        'statements': [for (final s in statements) [s.start, s.end, s.point]],
        'branches': [for (final b in branches) [b.kind, b.line, b.offset, b.points]],
        'decisions': [for (final d in decisions) [d.line, d.offset, d.shape, d.atoms, d.mask]],
        'regions': [for (final r in regions) [r.start, r.end, r.point, ?r.other]],
        'lines': [for (final MapEntry(:key, :value) in lines.entries) [key, ...value]],
        'unmeasured': unmeasured,
      };

  static SourceMap fromJson(Map<String, Object?> json) {
    final map = SourceMap(json['path'] as String, json['index'] as int)
      ..points = json['points'] as int
      ..skipped = json['skipped'] as String?;
    for (final row in (json['functions'] as List).cast<List>()) {
      map.functions.add(Function_(row[0] as String, row[1] as int, row[2] as int));
    }
    for (final row in (json['statements'] as List).cast<List>()) {
      map.statements.add(Span(row[0] as int, row[1] as int, row[2] as int));
    }
    for (final row in (json['branches'] as List).cast<List>()) {
      map.branches.add(Branch(row[0] as String, row[1] as int, row[2] as int, (row[3] as List).cast<int>()));
    }
    for (final row in (json['decisions'] as List).cast<List>()) {
      map.decisions.add(Decision(row[0] as int, row[1] as int, row[2] as String,
          [for (final a in row[3] as List) (a as List).cast<int>()], row[4] as int?));
    }
    for (final row in (json['regions'] as List).cast<List>()) {
      map.regions.add(Span(row[0] as int, row[1] as int, row[2] as int, row.length > 3 ? row[3] as int : null));
    }
    for (final row in (json['lines'] as List).cast<List>()) {
      map.lines[row[0] as int] = row.sublist(1).cast<int>();
    }
    map.unmeasured.addAll((json['unmeasured'] as Map).cast<String, int>());
    return map;
  }
}

class Span {
  const Span(this.start, this.end, this.point, [this.other]);
  final int start;
  final int end;
  final int point;

  /// A condition ran when it was true or when it was false.
  final int? other;
}

class Function_ {
  const Function_(this.name, this.line, this.point);
  final String name;
  final int line;
  final int point;
}

/// The ways out of one place: both sides of an `if`, the arms of a switch.
class Branch {
  const Branch(this.kind, this.line, this.offset, this.points);
  final String kind;
  final int line;
  final int offset;
  final List<int> points;
}

/// A boolean expression with two or more conditions. [shape] writes it with
/// the conditions as letters, for example `a&(b|c)`. Each atom is
/// `[offset, truePoint, falsePoint]`. [mask] is set when a condition can be
/// reached in more than one way, so that the whole vector has to be kept.
class Decision {
  const Decision(this.line, this.offset, this.shape, this.atoms, this.mask);
  final int line;
  final int offset;
  final String shape;
  final List<List<int>> atoms;
  final int? mask;
}
