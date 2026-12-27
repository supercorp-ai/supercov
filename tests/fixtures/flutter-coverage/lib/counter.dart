import 'package:flutter/material.dart';

/// Counts to its limit.
class Counter extends StatefulWidget {
  const Counter({super.key, this.limit, this.onFull});

  final int? limit;
  final VoidCallback? onFull;

  @override
  State<Counter> createState() => _CounterState();
}

class _CounterState extends State<Counter> {
  var _count = 0;

  bool get _full => _count >= (widget.limit ?? 10);

  void _add() {
    setState(() => _count++);
    if (_full) widget.onFull?.call();
  }

  @override
  Widget build(BuildContext context) {
    final style = Theme.of(context).textTheme.headlineMedium;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Text('$_count', style: style),
        if (_full)
          const Text('That is all')
        else ...[
          TextButton(onPressed: _add, child: const Text('Add')),
        ],
        if (_count > 1 && !_full)
          TextButton(
            onPressed: () => setState(() => _count = 0),
            child: const Text('Reset'),
          ),
      ],
    );
  }
}
