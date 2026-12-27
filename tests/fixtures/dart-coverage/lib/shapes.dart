import 'src/names.g.dart';

part 'src/totals.dart';

/// What the tests leave out, and nothing else, is what the script expects to
/// read as uncovered.
class Shapes {
  const Shapes(this._lengths);

  final Map<String, int> _lengths;

  static String classify(bool a, bool b, bool c) {
    if (a && (b || c)) {
      return 'yes';
    }

    return 'no';
  }

  static String size(int n) {
    if (n < 0) {
      return 'negative';
    } else if (n == 0) {
      return 'empty';
    } else {
      return n > 5 ? 'large' : 'small';
    }
  }

  static String kind(Object? value) {
    switch (value) {
      case int():
        return 'number';
      case String():
      case bool():
        return 'text or flag';
      case List():
        return 'list';
      default:
        return 'other';
    }
  }

  int length(String word) {
    _lengths[word] ??= word.length;

    return _lengths[word] ?? 0;
  }

  static Future<String> safely(Future<String> Function() work) async {
    try {
      return await work();
    } on FormatException {
      return 'invalid';
    } on StateError catch (error) {
      return error.message;
    } finally {
      finished++;
    }
  }

  static int finished = 0;

  static List<String> initials(List<String?> names) => [
        for (final name in names)
          if (name?.isNotEmpty ?? false) name![0] else '-',
      ];

  static String season(int month) => switch (month) {
        12 || 1 || 2 => 'winter',
        >= 3 && <= 5 => 'spring',
        _ when month.isNegative => throw RangeError.value(month),
        _ => titled('other'),
      };
}
