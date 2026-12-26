part of 'model.dart';

class InPart {
  InPart({required this.items, this.ready = false});
  final List<int> items;
  bool ready;
  int get total => items.fold(0, (sum, item) => sum + item);
  Future<int> later() async {
    await Future<void>.delayed(const Duration(milliseconds: 1));
    ready = true;
    return ready && items.isNotEmpty ? items.first : -1;
  }
}
