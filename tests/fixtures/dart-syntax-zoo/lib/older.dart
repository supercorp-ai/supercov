// @dart=2.19
/// A file of a Dart without patterns, where no expression can declare what
/// holds something.
library older;

bool all(bool a, bool b, bool c) => (a || b) && c;

bool any(bool a, bool b, bool c) => a && b || c;

class Tree {
  Tree(this.open, this.deep, [this.inner]) : wide = (open || deep) && inner != null;
  final bool open, deep, wide;
  final Tree? inner;
  List<int>? tags;
}

int depth(Tree? tree) => tree == null || !(tree.open && tree.deep || tree.wide) ? 0 : 1 + depth(tree.inner);

int? tags(Tree? tree) => tree?.inner?.tags?.length;

List<int> tagged(Tree tree, int tag) => tree.tags ??= [tag];

List<Object> sides(List<bool> of) => [for (final each in of) (each || of.length > 2) && of.first ? 'l' : 'r'];
