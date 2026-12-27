/// `?.`, `?[]`, `?..` and `!`.
library;

class Node {
  Node(this.value, [this.next]);
  final int value;
  Node? next;
  List<int>? tags;
  Node add(int tag) { (tags ??= []).add(tag); return this; }
  int call(int by) => value * by;
  int operator [](int at) => tags![at];
  void operator []=(int at, int tag) => tags![at] = tag;
}

class Leaf extends Node {
  Leaf(super.value);
  @override
  int call(int by) => super.call(by) + (super.next?.value ?? 0) + (this.next?.value ?? 0);
}

List<Object?> chained(Node? node) => [
      node?.value,
      node?.next?.value,
      node?.next?.next?.tags?.length,
      node?.tags?[0],
      node?.next?.tags?.first.isEven,
      node?.next?.call(2),
      node?.value.toString().length,
      [node?.next?.value ?? -1],
      node?.next?.tags?.map((tag) => tag > 5 ? 'high' : 'low').join(),
      (node?..add(1)..add(2))?.tags!.length,
      int?.parse('3'),
      node?.next?.tags!.length,
    ];

List<int>? changed(Node? node, int? by) {
  node?.next?.tags = null;
  node?.tags?[0] = by ?? 5;
  node?.tags?[0] += 1;
  node?.tags?[0]++;
  node?.next = null;
  node?.tags ??= [9];
  node
    ?..add(by ?? 3)
    ..next = Node(by == null ? 1 : 2);
  return node?.tags;
}

int again(Node? node) {
  // The second is known to be no null.
  final sum = node?.add(node.value).value;
  if (node?.next != null) return node!.next!.value;
  return sum ?? 0;
}
