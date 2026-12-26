import 'model.dart';

/// Works out which conditions of a decision were shown to matter on their own.
///
/// Short-circuit evaluation walks the conditions as a graph: each outcome of a
/// condition leads to the next condition or to the result. A condition is shown
/// to matter when two evaluations agree on everything else they looked at,
/// differ in it, and end differently.
class DecisionGraph {
  DecisionGraph(this.decision) {
    var at = 0;
    final shape = decision.shape;
    _Tree parse() {
      if (shape[at] == '!') {
        at++;
        return _Tree('!', parse(), null);
      }
      if (shape[at] == '(') {
        at++;
        final left = parse();
        final sign = shape[at++];
        final right = parse();
        at++; // the closing parenthesis
        return _Tree(sign, left, right);
      }
      final start = at;
      while (at < shape.length && '0123456789'.contains(shape[at])) {
        at++;
      }
      return _Tree(shape.substring(start, at), null, null);
    }

    _yes = List.filled(decision.atoms.length, 0);
    _no = List.filled(decision.atoms.length, 0);
    _link(parse(), _true, _false);
  }

  static const _true = -1, _false = -2;
  final Decision decision;
  late final List<int> _yes;
  late final List<int> _no;

  static int _first(_Tree tree) => tree.left == null ? int.parse(tree.sign) : _first(tree.left!);

  void _link(_Tree tree, int yes, int no) {
    switch (tree.sign) {
      case '!':
        _link(tree.left!, no, yes);
      case '&':
        _link(tree.left!, _first(tree.right!), no);
        _link(tree.right!, yes, no);
      case '|':
        _link(tree.left!, yes, _first(tree.right!));
        _link(tree.right!, yes, no);
      default:
        _yes[int.parse(tree.sign)] = yes;
        _no[int.parse(tree.sign)] = no;
    }
  }

  /// The conditions shown to matter, given which outcomes were seen (for a
  /// decision without a mask) or which whole evaluations were (with one).
  List<bool> shown(bool Function(int point) seen, Iterable<int> masks) =>
      decision.mask == null ? _fromOutcomes(seen) : _fromMasks(masks);

  List<bool> _fromOutcomes(bool Function(int point) seen) {
    bool saw(int atom, bool value) {
      final point = decision.atoms[atom][value ? 1 : 2];
      return point < 0 || seen(point);
    }

    Set<int> results(int atom, bool value) {
      if (!saw(atom, value)) return const {};
      final next = value ? _yes[atom] : _no[atom];
      return next < 0 ? {next} : {...results(next, true), ...results(next, false)};
    }

    return [
      for (var atom = 0; atom < decision.atoms.length; atom++)
        () {
          final yes = results(atom, true), no = results(atom, false);
          return yes.contains(_true) && no.contains(_false) || yes.contains(_false) && no.contains(_true);
        }()
    ];
  }

  int _result(int mask) {
    var atom = 0;
    while (true) {
      final next = mask >> 2 * atom & 2 != 0 ? _yes[atom] : _no[atom];
      if (next < 0) return next;
      atom = next;
    }
  }

  List<bool> _fromMasks(Iterable<int> masks) {
    final all = masks.toList();
    final shown = List.filled(decision.atoms.length, false);
    for (final a in all) {
      for (final b in all) {
        if (_result(a) == _result(b)) continue;
        int? only;
        var differ = 0;
        for (var atom = 0; atom < shown.length; atom++) {
          final x = a >> 2 * atom & 3, y = b >> 2 * atom & 3;
          if (x & 1 != 0 && y & 1 != 0 && x != y) {
            only = atom;
            differ++;
          }
        }
        if (differ == 1) shown[only!] = true;
      }
    }
    return shown;
  }
}

class _Tree {
  _Tree(this.sign, this.left, this.right);
  final String sign;
  final _Tree? left;
  final _Tree? right;
}
