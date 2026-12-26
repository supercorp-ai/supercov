// Prints, for each Dart file under the given folders, the byte ranges that
// rewriting needs, as the Dart team's own parser sees them. One JSON per line.
import 'dart:convert';
import 'dart:io';

import 'package:analyzer/dart/analysis/features.dart';
import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/token.dart';
import 'package:analyzer/dart/ast/visitor.dart';

void main(List<String> folders) {
  for (final folder in folders) {
    for (final entity in Directory(folder).listSync(recursive: true, followLinks: false)) {
      if (entity is! File || !entity.path.endsWith('.dart') || entity.path.contains('/.dart_tool/')) continue;
      final bytes = entity.readAsBytesSync();
      final String source;
      try {
        source = utf8.decode(bytes);
      } on FormatException {
        continue;
      }
      final result = parseString(
          content: source, featureSet: FeatureSet.latestLanguageVersion(), throwIfDiagnostics: false);
      final ranges = _Ranges();
      result.unit.accept(ranges);
      // Offsets count UTF-16 units; the other parser counts bytes.
      final ascii = bytes.length == source.length;
      final at = ascii ? null : _bytes(source);
      stdout.writeln(jsonEncode({
        'path': entity.path,
        'errors': result.errors.length,
        for (final MapEntry(:key, :value) in ranges.found.entries)
          key: [for (final row in value) [for (final offset in row) at == null ? offset : at[offset]]],
      }));
    }
  }
}

List<int> _bytes(String source) {
  final at = List.filled(source.length + 1, 0);
  var bytes = 0;
  for (var i = 0; i < source.length; i++) {
    at[i] = bytes;
    final unit = source.codeUnitAt(i);
    bytes += unit < 0x80 ? 1 : unit < 0x800 ? 2 : (unit & 0xF800) == 0xD800 ? 2 : 3;
  }
  at[source.length] = bytes;
  return at;
}

class _Ranges extends RecursiveAstVisitor<void> {
  final found = <String, List<List<int>>>{'logical': [], 'conditional': [], 'if': [], 'block': [], 'arrow': []};

  void _operands(Expression node, TokenType operator, List<int> into) {
    if (node is BinaryExpression && node.operator.type == operator) {
      _operands(node.leftOperand, operator, into);
      _operands(node.rightOperand, operator, into);
    } else {
      into.addAll([node.offset, node.end]);
    }
  }

  @override
  void visitBinaryExpression(BinaryExpression node) {
    final type = node.operator.type;
    final parent = node.parent;
    if ((type == TokenType.AMPERSAND_AMPERSAND || type == TokenType.BAR_BAR) &&
        !(parent is BinaryExpression && parent.operator.type == type)) {
      final row = <int>[];
      _operands(node, type, row);
      found['logical']!.add(row);
    }
    super.visitBinaryExpression(node);
  }

  @override
  void visitConditionalExpression(ConditionalExpression node) {
    found['conditional']!.add([
      node.condition.offset, node.condition.end, //
      node.thenExpression.offset, node.thenExpression.end,
      node.elseExpression.offset, node.elseExpression.end,
    ]);
    super.visitConditionalExpression(node);
  }

  @override
  void visitIfStatement(IfStatement node) {
    if (node.caseClause == null) found['if']!.add([node.expression.offset, node.expression.end, node.thenStatement.offset, node.thenStatement.end]);
    super.visitIfStatement(node);
  }

  @override
  void visitBlock(Block node) {
    found['block']!.add([node.offset, node.end]);
    super.visitBlock(node);
  }

  @override
  void visitExpressionFunctionBody(ExpressionFunctionBody node) {
    found['arrow']!.add([node.expression.offset, node.expression.end]);
    super.visitExpressionFunctionBody(node);
  }
}
