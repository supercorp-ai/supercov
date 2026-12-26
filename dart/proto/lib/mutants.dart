import 'package:analyzer/dart/analysis/results.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/token.dart';
import 'package:analyzer/dart/ast/visitor.dart';
import 'package:analyzer/dart/element/element.dart';
import 'package:analyzer/dart/element/nullability_suffix.dart';
import 'package:analyzer/dart/element/type.dart';

/// Where the switch between the original and the changed code stands.
enum Place {
  /// Around the changed expression or statement.
  here,

  /// Around a whole copy of the function body. Flow analysis then sees each
  /// version on its own, exactly as if the source had been edited.
  body,

  /// In no build but its own, because the language demands a constant there:
  /// the default value of a parameter, for example.
  own,

  /// Nowhere: the change does not compile.
  nowhere,
}

class Mutant {
  Mutant({
    required this.file,
    required this.line,
    required this.column,
    required this.operator,
    required this.original,
    required this.description,
    required this.start,
    required this.end,
    required this.text,
    required this.statement,
    required this.drops,
    required this.outer,
    required this.body,
  });

  int id = 0;
  final String file;
  final int line;
  final int column;
  final String operator;
  final String original;
  final String description;

  /// The changed range and what replaces it.
  final int start;
  final int end;
  final String text;

  /// A statement that is removed, not an expression that is replaced.
  final bool statement;

  /// `const` keywords the changed copy has to lose, and the constant
  /// expression they belong to.
  final List<(int, int)> drops;
  final (int, int)? outer;

  /// The enclosing function body: start, end and whether it is a block.
  final (int, int, bool)? body;

  Place place = Place.here;

  String status = 'pending';
  String? killer;
  String? message;

  /// The tests that never ended with it.
  (int, List<int>?)? hung;

  /// How many jobs it took, and their time together.
  int runs = 0;
  int micros = 0;

  (int, int) get site => switch (place) {
        Place.body => (body!.$1, body!.$2),
        _ => outer ?? (start, end),
      };

  Map<String, Object?> toJson() => {
        'id': id,
        'file': file,
        'line': line,
        'column': column,
        'operator': operator,
        'start': start,
        'end': end,
        'original': original,
        'description': description,
        'place': place.name,
        'status': status,
        'runs': runs,
        'micros': micros,
        'killer': ?killer,
        'message': ?message,
      };
}

/// One file with its mutants and what is needed to build them all in at once.
class MutantFile {
  MutantFile(this.path, this.source, this.importAt, {required this.part});
  final String path;
  final String source;
  final int importAt;
  final bool part;
  final mutants = <Mutant>[];

  /// Loop counters: (offset, closes a node, text).
  final counters = <(int, bool, String)>[];
}

/// A stretch of generated text that belongs to a mutant's changed copy.
class Copy {
  Copy(this.mutant, this.start, {required this.added});
  final int mutant;
  final int start;
  int end = 0;

  /// Whether the text stands beside the original, so that its line breaks move
  /// what follows.
  final bool added;
}

class Built {
  Built(this.text, this.copies);
  final String text;
  final List<Copy> copies;

  /// The line of the original source at [offset] of the text, which no copy
  /// contains.
  int lineAt(int offset) {
    int breaks(int from, int to) {
      var count = 0;
      for (var i = from; i < to; i++) {
        if (text.codeUnitAt(i) == 10) count++;
      }
      return count;
    }

    var line = 1 + breaks(0, offset);
    for (final copy in copies) {
      if (copy.added && copy.end <= offset) line -= breaks(copy.start, copy.end);
    }
    return line;
  }
}

/// Writes [file] with every mutant behind a switch, and with [own], if given,
/// in place for good.
Built build(MutantFile file, String runtime, {Mutant? own}) {
  final sites = [
    for (final mutant in file.mutants)
      if (mutant.place == Place.here || mutant.place == Place.body || mutant == own) mutant,
  ]..sort((a, b) {
      final (from, to) = a.site;
      final (from2, to2) = b.site;
      if (from != from2) return from - from2;
      if (to != to2) return to2 - to;
      return a.id - b.id;
    });
  final counters = file.counters.toList()
    ..sort((a, b) => a.$1 != b.$1 ? a.$1 - b.$1 : (a.$2 ? 0 : 1) - (b.$2 ? 0 : 1));

  // Copies [from, to) with the loop counters strictly inside it, and with
  // [edits], sorted ranges to replace.
  String slice(int from, int to, List<(int, int, String)> edits, {bool whole = false}) {
    final out = StringBuffer();
    var at = from, next = 0, edit = 0;
    while (next < counters.length && (whole ? counters[next].$1 < from : counters[next].$1 <= from)) {
      next++;
    }
    while (true) {
      final counter = next < counters.length && (whole ? counters[next].$1 <= to : counters[next].$1 < to)
          ? counters[next]
          : null;
      final change = edit < edits.length ? edits[edit] : null;
      if (counter == null && change == null) break;
      if (change == null || counter != null && counter.$1 <= change.$1) {
        next++;
        if (counter!.$1 < at) continue; // inside a replaced range
        out.write(file.source.substring(at, counter.$1));
        out.write(counter.$3);
        at = counter.$1;
      } else {
        edit++;
        if (change.$1 < at) continue;
        out.write(file.source.substring(at, change.$1));
        out.write(change.$3);
        at = change.$2;
      }
    }
    out.write(file.source.substring(at, to));
    return out.toString();
  }

  String changed(Mutant mutant) {
    final (from, to) = mutant.site;
    final edits = [
      for (final (start, end) in mutant.drops) (start, end, ''),
      (mutant.start, mutant.end, mutant.statement ? '{}' : '(${mutant.text})'),
    ]..sort((a, b) => a.$1 - b.$1);
    return '\uE000${mutant.id}\uE001${slice(from, to, edits)}\uE002';
  }

  String on(Mutant mutant) => 'identical(_\$s.m,${mutant.id})&&_\$s.r()';

  var next = 0;
  // The sites inside [from, to), each with its own sites inside.
  List<(int, int, String)> inside(int from, int to) {
    final found = <(int, int, String)>[];
    while (next < sites.length && sites[next].site.$1 < to) {
      final mutant = sites[next++];
      final (start, end) = mutant.site;
      if (end > to) throw StateError('mutant ${mutant.id} crosses the end of another');
      final original = slice(start, end, inside(start, end));
      final String text;
      if (mutant == own) {
        text = changed(mutant);
      } else if (mutant.place == Place.body) {
        text = mutant.body!.$3
            ? '{if(${on(mutant)})${changed(mutant)}else$original}'
            : '(${on(mutant)}?(${changed(mutant)}):($original))';
      } else if (mutant.statement) {
        // Marks an empty copy, so that an error here can be traced.
        text = 'if(!(${on(mutant)}))\uE000${mutant.id}!\uE001{$original}\uE002';
      } else {
        text = '(${on(mutant)}?(${changed(mutant)}):($original))';
      }
      found.add((start, end, text));
    }
    return found;
  }

  final all = inside(0, file.source.length);
  if (!file.part) {
    all.add((file.importAt, file.importAt, "import '$runtime' as _\$s;"));
    all.sort((a, b) => a.$1 - b.$1);
  }
  final marked = slice(0, file.source.length, all, whole: true);

  // Take the marks out and remember where they were.
  final out = StringBuffer();
  final copies = <Copy>[];
  final open = <Copy>[];
  for (var i = 0; i < marked.length; i++) {
    switch (marked.codeUnitAt(i)) {
      case 0xE000:
        final end = marked.indexOf('\uE001', i);
        final own = marked.substring(i + 1, end);
        final copy = Copy(int.parse(own.replaceFirst('!', '')), out.length, added: !own.endsWith('!'));
        copies.add(copy);
        open.add(copy);
        i = end;
      case 0xE002:
        open.removeLast().end = out.length;
      default:
        out.writeCharCode(marked.codeUnitAt(i));
    }
  }
  return Built(out.toString(), copies);
}

const _skippedMembers = {
  'toString', 'stringify', 'hashCode', 'props', 'debugFillProperties', 'dispose', 'noSuchMethod', 'main', //
};
const _skippedCalls = {'print', 'debugPrint', 'debugPrintStack', 'log'};
const _skippedTargets = {'log', 'logger', '_log', '_logger', 'Logger'};
const _debugArguments = {'debugLabel', 'debugName', 'debugOwner'};

/// Finds the mutants of one resolved file. The rules are those of
/// `dmkasperski/mutant`, so that both tools judge the same changes.
class Finder extends RecursiveAstVisitor<void> {
  Finder(this.result, this.file) : source = result.content;

  final ResolvedUnitResult result;
  final MutantFile file;
  final String source;
  final _seen = <String>{};
  late final _lines = source.split('\n');

  String _text(AstNode node) => source.substring(node.offset, node.end);
  static String _short(String text, [int max = 60]) {
    final one = text.replaceAll(RegExp(r'\s+'), ' ');
    return one.length <= max ? one : '${one.substring(0, max - 1)}…';
  }

  // --------------------------------------------------------------- loops

  void _count(Expression? condition, Statement? body) {
    if (condition != null && condition.unParenthesized is! BooleanLiteral) {
      file.counters.add((condition.offset, false, '(_\$s.t()?('));
      file.counters.add((condition.end, true, '):_\$s.n)'));
    } else if (body is Block) {
      file.counters.add((body.leftBracket.end, true, '_\$s.t();'));
    } else if (body != null) {
      file.counters.add((body.offset, false, '{_\$s.t();'));
      file.counters.add((body.end, true, '}'));
    }
  }

  @override
  void visitForStatement(ForStatement node) {
    final parts = node.forLoopParts;
    _count(parts is ForParts ? parts.condition : null, node.body);
    super.visitForStatement(node);
  }

  @override
  void visitForElement(ForElement node) {
    final parts = node.forLoopParts;
    if (parts is ForParts) _count(parts.condition, null);
    super.visitForElement(node);
  }

  @override
  void visitDoStatement(DoStatement node) {
    _count(node.condition, node.body);
    super.visitDoStatement(node);
  }

  // ------------------------------------------------------- what is left alone

  @override
  void visitAssertStatement(AssertStatement node) {}

  @override
  void visitAssertInitializer(AssertInitializer node) {}

  @override
  void visitAnnotation(Annotation node) {}

  @override
  void visitMethodDeclaration(MethodDeclaration node) {
    if (!_skippedMembers.contains(node.name.lexeme)) super.visitMethodDeclaration(node);
  }

  @override
  void visitFunctionDeclaration(FunctionDeclaration node) {
    if (node.parent is CompilationUnit && _skippedMembers.contains(node.name.lexeme)) return;
    super.visitFunctionDeclaration(node);
  }

  // ------------------------------------------------------------- operators

  @override
  void visitBinaryExpression(BinaryExpression node) {
    final left = node.leftOperand, right = node.rightOperand;
    final sign = node.operator.lexeme;
    void swap(String kind, String other) => _expression(
        node, kind, '${_text(left)} $other ${_text(right)}', '$sign → $other',
        at: node.operator.offset);
    switch (node.operator.type) {
      case TokenType.AMPERSAND_AMPERSAND:
        if (!_guards(left)) swap('logical', '||');
      case TokenType.BAR_BAR:
        if (!_guards(left)) swap('logical', '&&');
      case TokenType.EQ_EQ || TokenType.BANG_EQ:
        final promotes = left is NullLiteral && _promotable(right) || right is NullLiteral && _promotable(left);
        if (!promotes) swap('equality', sign == '==' ? '!=' : '==');
      case TokenType.QUESTION_QUESTION:
        _expression(node, 'null-coalesce', _text(right), '${_text(left)} ?? … → fallback only',
            at: node.operator.offset);
      default:
        if (_number(left.staticType) && _number(right.staticType)) {
          final real = _double(left.staticType) || _double(right.staticType);
          final whole = _int(left.staticType) && _int(right.staticType);
          switch (sign) {
            case '<':
              swap('relational', '<=');
            case '<=':
              swap('relational', '<');
            case '>':
              swap('relational', '>=');
            case '>=':
              swap('relational', '>');
            case '+':
              swap('arithmetic', '-');
            case '-':
              swap('arithmetic', '+');
            case '*':
              if (real || whole) swap('arithmetic', real ? '/' : '~/');
            case '/':
              if (real) swap('arithmetic', '*');
            case '%' || '~/':
              if (whole) swap('arithmetic', '*');
          }
          for (final operand in [left, right]) {
            if (operand is IntegerLiteral && operand.value != null) {
              final value = operand.value!;
              _expression(operand, 'number-literal', '${value + 1}', '$value → ${value + 1}');
            }
          }
        }
    }
    super.visitBinaryExpression(node);
  }

  @override
  void visitPrefixExpression(PrefixExpression node) {
    final operand = _text(node.operand);
    switch (node.operator.lexeme) {
      case '!':
        _expression(node, 'remove-not', '($operand)', '!x → x');
      case '-' when _number(node.operand.staticType):
        _expression(node, 'unary-minus', '($operand)', '-x → x');
      case '++':
        _expression(node, 'incdec', '--$operand', '++ → --');
      case '--':
        _expression(node, 'incdec', '++$operand', '-- → ++');
    }
    super.visitPrefixExpression(node);
  }

  @override
  void visitPostfixExpression(PostfixExpression node) {
    final operand = _text(node.operand);
    switch (node.operator.lexeme) {
      case '++':
        _expression(node, 'incdec', '$operand--', '++ → --');
      case '--':
        _expression(node, 'incdec', '$operand++', '-- → ++');
    }
    super.visitPostfixExpression(node);
  }

  @override
  void visitBooleanLiteral(BooleanLiteral node) =>
      _expression(node, 'bool-literal', '${!node.value}', '${node.value} → ${!node.value}');

  @override
  void visitIfStatement(IfStatement node) {
    if (node.caseClause == null) _negate(node.expression);
    super.visitIfStatement(node);
  }

  @override
  void visitIfElement(IfElement node) {
    if (node.caseClause == null) _negate(node.expression);
    super.visitIfElement(node);
  }

  @override
  void visitWhileStatement(WhileStatement node) {
    _count(node.condition, node.body);
    _negate(node.condition);
    super.visitWhileStatement(node);
  }

  @override
  void visitConditionalExpression(ConditionalExpression node) {
    _negate(node.condition);
    super.visitConditionalExpression(node);
  }

  void _negate(Expression condition) {
    final inner = condition.unParenthesized;
    if (inner is BinaryExpression &&
        const {'<', '<=', '>', '>=', '==', '!=', '&&', '||'}.contains(inner.operator.lexeme)) {
      return;
    }
    if (inner is PrefixExpression && inner.operator.lexeme == '!' || inner is BooleanLiteral || _guards(inner)) return;
    _expression(condition, 'negate-condition', '!(${_text(condition)})', 'cond → !cond');
  }

  @override
  void visitReturnStatement(ReturnStatement node) {
    if (node.expression case final value?) _returned(value);
    super.visitReturnStatement(node);
  }

  @override
  void visitExpressionFunctionBody(ExpressionFunctionBody node) {
    _returned(node.expression);
    final value = node.expression;
    if (!node.isAsynchronous && !node.isGenerator && value.staticType is VoidType && _removable(value)) {
      _expression(value, 'void-call', 'null', 'remove call ${_short(_text(value))}');
    }
    super.visitExpressionFunctionBody(node);
  }

  void _returned(Expression value) {
    final body = value.thisOrAncestorOfType<FunctionBody>();
    if (body == null || body.isGenerator) return;
    final type = value.staticType;
    if (type == null || type is DynamicType || type is VoidType) return;
    if (type.isDartAsyncFuture || type.isDartAsyncFutureOr) return;
    final inner = value.unParenthesized;
    String? other;
    if (type.nullabilitySuffix == NullabilitySuffix.question) {
      if (inner is! NullLiteral) other = 'null';
    } else if (type.isDartCoreBool) {
      if (inner is! BooleanLiteral && !(inner is PrefixExpression && inner.operator.lexeme == '!')) {
        other = '!(${_text(value)})';
      }
    } else if (type.isDartCoreInt || type.isDartCoreNum) {
      other = inner is IntegerLiteral && inner.value == 0 ? '1' : '0';
    } else if (type.isDartCoreDouble) {
      other = inner is DoubleLiteral && inner.value == 0 ? '1.0' : '0.0';
    } else if (type.isDartCoreString) {
      if (!(inner is SimpleStringLiteral && inner.value.isEmpty)) other = "''";
    }
    if (other != null) {
      _expression(value, 'return-value', other, 'return ${_short(_text(value))} → return $other');
    }
  }

  static bool _removable(Expression call) {
    if (call is FunctionExpressionInvocation) return true;
    if (call is! MethodInvocation) return false;
    final target = call.target;
    return !_skippedCalls.contains(call.methodName.name) &&
        target is! SuperExpression &&
        !(target is SimpleIdentifier && _skippedTargets.contains(target.name));
  }

  @override
  void visitExpressionStatement(ExpressionStatement node) {
    if (node.parent is Block || node.parent is SwitchMember) {
      var value = node.expression;
      if (value is AwaitExpression) value = value.expression;
      if (_removable(value)) {
        _add(node, 'void-call', '', 'remove call ${_short(_text(node))}', statement: true);
      } else if (value is AssignmentExpression) {
        final written = value.writeElement;
        if (written is! LocalVariableElement && written is! FormalParameterElement) {
          _add(node, 'remove-assignment', '', 'remove assignment ${_short(_text(node))}', statement: true);
        }
      }
    }
    super.visitExpressionStatement(node);
  }

  // --------------------------------------------------------------- helpers

  void _expression(Expression node, String operator, String text, String description, {int? at}) =>
      _add(node, operator, text, description, at: at);

  void _add(AstNode node, String operator, String text, String description, {int? at, bool statement = false}) {
    if (text.contains('\n')) {
      if (text.contains('//') || text.contains('/*') || text.contains("'''") || text.contains('"""')) return;
      text = text.replaceAll(RegExp(r'\s*\n\s*'), ' ');
    }
    final place = result.lineInfo.getLocation(at ?? node.offset);
    if (_ignored(place.lineNumber) || _debugging(node)) return;
    final constant = _constant(node);
    if (constant == null) return;
    if (!_seen.add('${node.offset}:${node.end}:$statement:$text')) return;
    final body = node.thisOrAncestorOfType<FunctionBody>();
    file.mutants.add(Mutant(
      file: file.path,
      line: place.lineNumber,
      column: place.columnNumber,
      operator: operator,
      original: _short(_text(node), 120),
      description: description,
      start: node.offset,
      end: node.end,
      text: text,
      statement: statement,
      drops: constant.$1,
      outer: constant.$2,
      body: switch (body) {
        BlockFunctionBody(:final block) => (block.offset, block.end, true),
        ExpressionFunctionBody(:final expression) => (expression.offset, expression.end, false),
        _ => null,
      },
    )..place = _demanded(node) ? Place.own : Place.here);
  }

  /// Whether [node] has to be constant although nothing around it says so: a
  /// default value, or what a const constructor sets. No switch can stand
  /// there, so the change needs a build of its own.
  static bool _demanded(AstNode node) {
    for (AstNode? at = node; at != null; at = at.parent) {
      if (at is FunctionBody || at is Statement) return false;
      if (at is FormalParameterDefaultClause) return true;
      if (at is ConstructorInitializer) {
        final owner = at.parent;
        return owner is ConstructorDeclaration && owner.constKeyword != null ||
            owner is PrimaryConstructorBody && owner.declaration?.constKeyword != null;
      }
      if (at is FieldDeclaration) {
        if (at.isStatic) return false;
        if (at.thisOrAncestorOfType<EnumDeclaration>() != null) return true;
        final owner = at.thisOrAncestorOfType<ClassDeclaration>();
        if (owner == null) return false;
        final name = owner.namePart;
        return owner.body.members.any((member) => member is ConstructorDeclaration && member.constKeyword != null) ||
            name is PrimaryConstructorDeclaration && name.constKeyword != null;
      }
    }
    return false;
  }

  bool _ignored(int line) {
    bool has(int line) => line >= 1 && line <= _lines.length && _lines[line - 1].contains('mutant:ignore');
    return has(line) || has(line - 1) && _lines[line - 2].trim().startsWith('//');
  }

  static bool _debugging(AstNode node) {
    for (AstNode? at = node; at != null; at = at.parent) {
      if (at is NamedArgument && _debugArguments.contains(at.name.lexeme)) return true;
      if (at is Statement || at is FunctionBody) return false;
    }
    return false;
  }

  /// The `const` keywords around [node] and the outermost expression that has
  /// one, or null where the language demands a constant.
  static (List<(int, int)>, (int, int)?)? _constant(AstNode node) {
    final parent = node.parent;
    final constant = node is Expression
        ? node.inConstantContext
        : parent is Expression && parent.inConstantContext;
    if (!constant) return (const [], null);
    final drops = <(int, int)>[];
    (int, int)? outer;
    for (AstNode? at = node; at != null; at = at.parent) {
      final keyword = switch (at) {
        InstanceCreationExpression(:final keyword?) when keyword.keyword == Keyword.CONST => keyword,
        TypedLiteral(:final constKeyword?) => constKeyword,
        RecordLiteral(:final constKeyword?) => constKeyword,
        _ => null,
      };
      if (keyword != null) {
        drops.add((keyword.offset, keyword.end));
        outer = (at.offset, at.end);
      } else if (at is VariableDeclarationList && at.isConst ||
          at is Annotation ||
          at is ConstantPattern ||
          at is SwitchCase ||
          at is FormalParameterDefaultClause ||
          at is FormalParameter ||
          at is EnumConstantArguments) {
        return null;
      }
      if (at is Statement || at is FunctionBody || at is ClassMember || at is CompilationUnitMember) break;
    }
    return (drops, outer);
  }

  static bool _promotable(Expression node) {
    final inner = node.unParenthesized;
    return inner is SimpleIdentifier &&
        (inner.element is LocalVariableElement || inner.element is FormalParameterElement);
  }

  static bool _guards(Expression node) {
    final finder = _GuardFinder();
    node.accept(finder);
    return finder.found;
  }

  static bool _number(DartType? type) =>
      type != null &&
      type.nullabilitySuffix == NullabilitySuffix.none &&
      (type.isDartCoreInt || type.isDartCoreDouble || type.isDartCoreNum);
  static bool _int(DartType? type) => type != null && type.isDartCoreInt;
  static bool _double(DartType? type) => type != null && type.isDartCoreDouble;
}

class _GuardFinder extends RecursiveAstVisitor<void> {
  bool found = false;

  @override
  void visitIsExpression(IsExpression node) => found = true;

  @override
  void visitBinaryExpression(BinaryExpression node) {
    if ((node.operator.type == TokenType.EQ_EQ || node.operator.type == TokenType.BANG_EQ) &&
        (node.leftOperand is NullLiteral || node.rightOperand is NullLiteral)) {
      found = true;
    }
    super.visitBinaryExpression(node);
  }

  @override
  void visitFunctionExpression(FunctionExpression node) {}
}
