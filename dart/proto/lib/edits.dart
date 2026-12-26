/// Collects insertions and replacements for one source text and renders it.
///
/// Nothing inserted holds a line break, so every line keeps its number. At one
/// offset, what ends there comes before what starts there. Visitors add the
/// opening text before they visit the children and the closing text after, so
/// nested nodes that share an offset nest in the right order.
class Edits {
  Edits(this.source);

  final String source;
  final _closing = <int, List<Object>>{};
  final _opening = <int, List<Object>>{};
  final _replaced = <int, (int, String)>{};

  /// Inserts [text] where a node starts. A [StringBuffer] may be filled later.
  void open(int offset, Object text) => (_opening[offset] ??= []).add(text);

  /// Inserts [text] where a node or a token ends.
  void close(int offset, Object text) => (_closing[offset] ??= []).add(text);

  void replace(int start, int end, String text) => _replaced[start] = (end, text);

  bool get isEmpty => _opening.isEmpty && _closing.isEmpty && _replaced.isEmpty;

  String render() {
    final offsets = {..._closing.keys, ..._opening.keys, ..._replaced.keys}.toList()..sort();
    final out = StringBuffer();
    var from = 0;
    for (final offset in offsets) {
      if (offset < from) continue; // inside a replaced range
      out.write(source.substring(from, offset));
      from = offset;
      _closing[offset]?.forEach(out.write);
      _opening[offset]?.forEach(out.write);
      if (_replaced[offset] case (final end, final text)) {
        out.write(text);
        from = end;
      }
    }
    out.write(source.substring(from));
    return out.toString();
  }
}
