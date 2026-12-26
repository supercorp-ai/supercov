import 'package:analyzer/dart/analysis/features.dart';
import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:analyzer/dart/ast/token.dart';
import 'package:analyzer/dart/ast/visitor.dart';
import 'package:analyzer/source/line_info.dart';
import 'package:pub_semver/pub_semver.dart';

import 'edits.dart';
import 'model.dart';

/// Rewrites one source file so that it records which of its points run.
class Instrumented {
  Instrumented(this.text, this.map);
  final String text;
  final SourceMap map;
}

FeatureSet featuresFor(Version language) =>
    FeatureSet.fromEnableFlags2(sdkLanguageVersion: language, flags: const []);

final _generatedName = RegExp(
    r'\.(g|freezed|mocks|gr|config|gen|pb|pbenum|pbjson|pbserver|pbgrpc|chopper|swagger|reflectable|template)\.dart$');
final _generatedHeader = RegExp(r'^\s*//.*(GENERATED CODE|DO NOT (MODIFY|EDIT))', multiLine: true, caseSensitive: false);

/// Where `flutter gen-l10n` puts what it writes; its files say nothing about it.
String? localizations;

bool isGenerated(String path, String source) =>
    localizations != null && path.startsWith('$localizations/') ||
    _generatedName.hasMatch(path) || _generatedHeader.hasMatch(source.length > 600 ? source.substring(0, 600) : source);

/// Where an import can go without moving a line: before the first directive
/// that is not `library`, or before the first declaration.
int importOffset(CompilationUnit unit) {
  for (final directive in unit.directives) {
    if (directive is! LibraryDirective) return directive.offset;
  }
  if (unit.directives.isNotEmpty) return unit.directives.last.end;
  if (unit.declarations.isNotEmpty) return unit.declarations.first.offset;
  return unit.end;
}

bool isPart(CompilationUnit unit) => unit.directives.any((directive) => directive is PartOfDirective);

Instrumented instrument({
  required String path,
  required String source,
  required int index,
  required String runtime,
  required Version language,
}) {
  final map = SourceMap(path, index);
  if (isGenerated(path, source)) return Instrumented(source, map..skipped = 'generated');
  final parsed = parseString(content: source, path: path, featureSet: featuresFor(language), throwIfDiagnostics: false);
  if (parsed.errors.isNotEmpty) {
    return Instrumented(source, map..skipped = 'does not parse: ${parsed.errors.first.message}');
  }
  final unit = parsed.unit;
  final edits = Edits(source);
  if (!isPart(unit)) edits.open(importOffset(unit), "import '$runtime' as _\$s;");
  final visitor = _Coverage(map, edits, unit.lineInfo, patterns: language >= Version(3, 0, 0));
  unit.accept(visitor);
  _lines(unit, map, visitor.quiet);
  for (final (offset, point) in visitor._starts) {
    final points = map.lines[visitor._line(offset)] ??= [];
    if (!points.contains(point)) points.add(point);
  }
  var text = edits.render();
  if (map.points > 0) {
    text += '\nint ${[for (var p = 0; p < map.points; p++) '_\$${index}_$p=0'].join(',')}'
        '${visitor.shared.map((name) => ',$name=0').join()};\n';
  }
  return Instrumented(text, map);
}

/// Finds the innermost range of every token and notes its point on the line.
void _lines(CompilationUnit unit, SourceMap map, List<(int, int)> skipped) {
  final regions = [...map.regions]..sort((a, b) => a.start != b.start ? a.start - b.start : b.end - a.end);
  final parameters = [...skipped]..sort((a, b) => a.$1 - b.$1);
  var parameter = 0;
  const quiet = {
    TokenType.CLOSE_CURLY_BRACKET, TokenType.OPEN_CURLY_BRACKET, TokenType.CLOSE_PAREN, //
    TokenType.CLOSE_SQUARE_BRACKET, TokenType.SEMICOLON, TokenType.COMMA, TokenType.OPEN_PAREN,
  };
  final open = <Span>[];
  var next = 0;
  for (Token? token = unit.beginToken; token != null && !token.isEof; token = token.next) {
    while (next < regions.length && regions[next].start <= token.offset) {
      open.add(regions[next++]);
    }
    open.removeWhere((region) => region.end <= token!.offset);
    while (parameter < parameters.length && parameters[parameter].$2 <= token.offset) {
      parameter++;
    }
    if (parameter < parameters.length && parameters[parameter].$1 <= token.offset) continue;
    if (open.isEmpty || quiet.contains(token.type)) continue;
    var best = open.first;
    for (final region in open) {
      if (region.end - region.start <= best.end - best.start) best = region;
    }
    final line = unit.lineInfo.getLocation(token.offset).lineNumber;
    final points = map.lines[line] ??= [];
    for (final point in [best.point, ?best.other]) {
      if (!points.contains(point)) points.add(point);
    }
  }
}

/// Where the variable that keeps one evaluation of a decision is declared, so
/// that recursion, exceptions and `await` cannot mix two evaluations up.
abstract class _Slot {
  /// Returns the text that reads and writes the variable.
  String declare(String name);
}

class _StatementSlot implements _Slot {
  final text = StringBuffer();
  @override
  String declare(String name) {
    text.write('int $name=0;');
    return name;
  }
}

/// A variable of a pattern cannot be assigned in its own case, so it holds an
/// object with one field.
class _ExpressionSlot implements _Slot {
  final open = StringBuffer();
  final close = StringBuffer();
  @override
  String declare(String name) {
    open.write('(switch(_\$s.K()){final $name=>(');
    close.write(')})');
    return '$name.m';
  }
}

/// Before Dart 3 an expression cannot declare a variable: use one per library.
class _SharedSlot implements _Slot {
  _SharedSlot(this.names);
  final List<String> names;
  @override
  String declare(String name) {
    names.add(name);
    return name;
  }
}

class _Coverage extends RecursiveAstVisitor<void> {
  _Coverage(this.map, this.edits, this.lineInfo, {required this.patterns});

  final SourceMap map;
  final Edits edits;
  final LineInfo lineInfo;
  final bool patterns;
  final shared = <String>[];

  /// Where functions start. The line counts even if it holds only `() {`.
  final _starts = <(int, int)>[];

  /// Parameter lists: declarations, not code that runs.
  final quiet = <(int, int)>[];
  void _quiet(FormalParameterList? list) {
    if (list != null) quiet.add((list.offset, list.end));
  }

  _Slot? _slot;
  bool _assert = false;
  bool _constClass = false;

  // ------------------------------------------------------------- probe text

  int _point() => map.points++;
  String _name(int point) => '_\$${map.index}_$point';
  String _record(int point) => '${_name(point)}=_\$s.h(${map.index << 16 | point})';
  String _hit(int point) => 'if(!identical(${_name(point)},_\$s.e))${_record(point)};';
  String _true(int point) => '(identical(${_name(point)},_\$s.e)||_\$s.b(${_record(point)}))';

  int _line(int offset) => lineInfo.getLocation(offset).lineNumber;
  void _region(int start, int end, int point, [int? other]) => map.regions.add(Span(start, end, point, other));
  void _unmeasured(String kind) => map.unmeasured[kind] = (map.unmeasured[kind] ?? 0) + 1;

  void _branch(String kind, int offset, List<int> points) =>
      map.branches.add(Branch(kind, _line(offset), offset, points));

  // ------------------------------------------------------------- statements

  /// Probes each of [statements] and returns the point that runs first.
  /// [start] is the end of the token before the first one.
  int _statements(List<Statement> statements, int start) {
    int? entry;
    for (final (i, statement) in statements.indexed) {
      final point = _statement(statement);
      if (i == 0) entry = point;
    }
    if (entry == null) {
      entry = _point();
      edits.close(start, _hit(entry));
    }
    return entry;
  }

  int _block(Block block) => _statements(block.statements, block.leftBracket.end);

  /// The body of an `if` or a loop, which may be a statement without braces.
  int _arm(Statement statement) {
    if (statement is Block) return _block(statement);
    edits.open(statement.offset, '{');
    var point = _statement(statement);
    if (point == null) {
      point = _point();
      edits.open(statement.offset, _hit(point));
    }
    edits.close(statement.end, '}');
    return point;
  }

  int? _statement(Statement statement) {
    switch (statement) {
      case Block():
        return _block(statement);
      case EmptyStatement():
        return null;
      case FunctionDeclarationStatement():
        statement.functionDeclaration.accept(this);
        return null;
      case VariableDeclarationStatement():
        if (statement.variables.isConst) return null;
        if (statement.variables.variables.every((variable) => variable.initializer == null)) return null;
      default:
    }
    final point = _point();
    map.statements.add(Span(statement.offset, statement.end, point));
    _region(statement.offset, statement.end, point);
    edits.open(statement.offset, _hit(point));
    final slot = _StatementSlot();
    edits.open(statement.offset, slot.text);
    final saved = _slot;
    _slot = slot;
    _inside(statement);
    _slot = saved;
    return point;
  }

  void _inside(Statement statement) {
    switch (statement) {
      case LabeledStatement():
        final inner = statement.statement;
        if (inner is Block) {
          _block(inner);
        } else {
          _inside(inner);
        }
      case IfStatement():
        _if(statement);
      case ForStatement():
        final exit = _forParts(statement.forLoopParts);
        final body = _arm(statement.body);
        _branch('loop', statement.offset, [body, ?exit]);
      case WhileStatement():
        final exit = _outcomes(statement.condition, enter: false).$2;
        final body = _arm(statement.body);
        _branch('loop', statement.offset, [body, ?exit]);
      case DoStatement():
        _arm(statement.body);
        final (again, exit) = _outcomes(statement.condition, enter: true);
        _branch('loop', statement.whileKeyword.offset, [?again, ?exit]);
      case SwitchStatement():
        statement.expression.accept(this);
        final arms = <int>[];
        final labels = <SwitchMember>[];
        for (final member in statement.members) {
          if (member is SwitchPatternCase) _when(member.guardedPattern);
          labels.add(member);
          if (member.statements.isEmpty) continue;
          final arm = _statements(member.statements, member.colon.end);
          arms.add(arm);
          for (final label in labels) {
            _region(label.offset, label.colon.end, arm);
          }
          labels.clear();
        }
        _branch('switch', statement.offset, arms);
      case TryStatement():
        _block(statement.body);
        for (final clause in statement.catchClauses) {
          _branch('catch', clause.offset, [_block(clause.body)]);
        }
        if (statement.finallyBlock case final block?) _block(block);
      case AssertStatement():
        final saved = _assert;
        _assert = true;
        statement.visitChildren(this);
        _assert = saved;
      default:
        statement.visitChildren(this);
    }
  }

  void _if(IfStatement node) {
    if (node.caseClause case final clause?) {
      node.expression.accept(this);
      _when(clause.guardedPattern);
    } else {
      _condition(node.expression);
    }
    final then = _arm(node.thenStatement);
    final int other;
    if (node.elseStatement case final statement?) {
      other = _arm(statement);
    } else {
      other = _point();
      edits.close(node.thenStatement.end, 'else{${_hit(other)}}');
    }
    _branch('if', node.offset, [then, other]);
  }

  /// Returns the point of leaving the loop by its condition, if it has one.
  int? _forParts(ForLoopParts parts) {
    switch (parts) {
      case ForParts():
        if (parts is ForPartsWithDeclarations) parts.variables.accept(this);
        if (parts is ForPartsWithExpression) parts.initialization?.accept(this);
        if (parts is ForPartsWithPattern) parts.variables.accept(this);
        final condition = parts.condition;
        final exit = condition == null ? null : _outcomes(condition, enter: false).$2;
        for (final updater in parts.updaters) {
          updater.accept(this);
        }
        return exit;
      case ForEachParts():
        parts.iterable.accept(this);
        return null;
    }
  }

  // ------------------------------------------------------------- conditions

  void _when(GuardedPattern pattern) {
    if (pattern.whenClause case final clause?) {
      final (yes, no) = _outcomes(clause.expression, enter: true);
      if (yes != null) _region(clause.offset, clause.end, yes, no);
      _branch('when', clause.offset, [?yes, ?no]);
    }
  }

  /// Records how [condition] came out. The form keeps what flow analysis learns
  /// from it: with `|| true` and `&& false` the other outcome is unreachable,
  /// so both sides keep exactly the promotions of the condition.
  (int?, int?) _outcomes(Expression condition, {required bool enter}) {
    if (_assert || condition.unParenthesized is BooleanLiteral) {
      condition.accept(this);
      return (null, null);
    }
    final yes = enter ? _point() : null;
    final no = _point();
    edits.open(condition.offset, '((');
    _condition(condition);
    edits.close(condition.end,
        yes == null ? ')||!${_true(no)}&&false)' : ')?(${_true(yes)}||true):(!${_true(no)}&&false))');
    return (yes, no);
  }

  /// Visits a condition whose outcomes are recorded elsewhere. With two or more
  /// parts, each part records its own outcomes.
  void _condition(Expression condition) {
    final atoms = <Expression>[];
    final shape = _shape(condition, atoms);
    if (_assert || atoms.length < 2) {
      condition.accept(this);
      return;
    }
    // A condition that can be reached in only one way fixes what came before
    // it, so its own outcomes are the whole vector. Otherwise keep a mask.
    final masked = _paths(condition, 1, <int>[]).any((ways) => ways > 1) && atoms.length <= 30;
    String? mask;
    final id = map.decisions.length;
    if (masked) {
      mask = (_slot ?? _SharedSlot(shared)).declare('_\$m${map.index}_$id');
      map.masks++;
      edits.open(condition.offset, '((');
    }
    final rows = <List<int>>[];
    for (final (i, atom) in atoms.indexed) {
      if (atom is BooleanLiteral) {
        rows.add([atom.offset, -1, -1]);
        continue;
      }
      final yes = _point(), no = _point();
      rows.add([atom.offset, yes, no]);
      if (i > 0) _region(atom.offset, atom.end, yes, no);
      final sawYes = mask == null ? '' : '_\$s.b($mask|=${3 << 2 * i})&&';
      final sawNo = mask == null ? '' : '_\$s.b($mask|=${1 << 2 * i})&&';
      edits.open(atom.offset, '((');
      atom.accept(this);
      edits.close(atom.end, ')?($sawYes${_true(yes)}||true):(!($sawNo${_true(no)})&&false))');
    }
    if (mask != null) {
      final keep = '_\$s.b($mask=_\$s.v(${map.index << 16 | id},$mask))';
      edits.close(condition.end, ')?($keep||true):(!$keep&&false))');
    }
    map.decisions.add(Decision(_line(condition.offset), condition.offset, shape, rows, masked ? id : null));
  }

  static bool _logical(Expression e) =>
      e is BinaryExpression &&
      (e.operator.type == TokenType.AMPERSAND_AMPERSAND || e.operator.type == TokenType.BAR_BAR);

  static String _shape(Expression e, List<Expression> atoms) {
    final inner = e.unParenthesized;
    if (inner is BinaryExpression && _logical(inner)) {
      final sign = inner.operator.type == TokenType.AMPERSAND_AMPERSAND ? '&' : '|';
      final left = _shape(inner.leftOperand, atoms);
      return '($left$sign${_shape(inner.rightOperand, atoms)})';
    }
    if (inner is PrefixExpression &&
        inner.operator.type == TokenType.BANG &&
        _logical(inner.operand.unParenthesized)) {
      return '!${_shape(inner.operand, atoms)}';
    }
    atoms.add(inner);
    return '${atoms.length - 1}';
  }

  /// In how many ways each condition of [e] can be reached.
  static List<int> _paths(Expression e, int ways, List<int> atoms) {
    (int, int) walk(Expression e, int ways) {
      final inner = e.unParenthesized;
      if (inner is BinaryExpression && _logical(inner)) {
        final (yes, no) = walk(inner.leftOperand, ways);
        if (inner.operator.type == TokenType.AMPERSAND_AMPERSAND) {
          final (yes2, no2) = walk(inner.rightOperand, yes);
          return (yes2, no + no2);
        }
        final (yes2, no2) = walk(inner.rightOperand, no);
        return (yes + yes2, no2);
      }
      if (inner is PrefixExpression &&
          inner.operator.type == TokenType.BANG &&
          _logical(inner.operand.unParenthesized)) {
        final (yes, no) = walk(inner.operand, ways);
        return (no, yes);
      }
      atoms.add(ways);
      return (ways, ways);
    }

    walk(e, ways);
    return atoms;
  }

  // ------------------------------------------------------------ expressions

  /// Records that [e] is about to be evaluated. `Never` on the other side keeps
  /// its type, its context type and its promotions.
  int _wrapped(Expression e, {bool fresh = false}) {
    final point = _point();
    _region(e.offset, e.end, point);
    edits.open(e.offset, '(${_true(point)}?(');
    final saved = _slot;
    _ExpressionSlot? slot;
    if (fresh) {
      if (patterns) {
        _slot = slot = _ExpressionSlot();
        edits.open(e.offset, slot.open);
      } else {
        _slot = _SharedSlot(shared);
      }
    }
    e.accept(this);
    if (slot != null) edits.close(e.end, slot.close);
    _slot = saved;
    edits.close(e.end, '):_\$s.n)');
    return point;
  }

  int? _element(CollectionElement element) {
    switch (element) {
      case Expression():
        return _wrapped(element);
      case SpreadElement():
        return _wrapped(element.expression);
      case NullAwareElement():
        return _wrapped(element.value);
      case MapLiteralEntry():
        final point = _wrapped(element.key);
        element.value.accept(this);
        return point;
      default:
        element.accept(this);
        return null;
    }
  }

  @override
  void visitBinaryExpression(BinaryExpression node) {
    if (_logical(node)) {
      if (_assert) {
        node.visitChildren(this);
      } else {
        _condition(node);
      }
    } else if (node.operator.type == TokenType.QUESTION_QUESTION) {
      node.leftOperand.accept(this);
      _branch('??', node.operator.offset, [_wrapped(node.rightOperand)]);
    } else {
      node.visitChildren(this);
    }
  }

  @override
  void visitAssignmentExpression(AssignmentExpression node) {
    node.leftHandSide.accept(this);
    if (node.operator.type == TokenType.QUESTION_QUESTION_EQ) {
      _branch('??', node.operator.offset, [_wrapped(node.rightHandSide)]);
    } else {
      node.rightHandSide.accept(this);
    }
  }

  @override
  void visitConditionalExpression(ConditionalExpression node) {
    _condition(node.condition);
    final then = _wrapped(node.thenExpression);
    final other = _wrapped(node.elseExpression);
    _branch('?:', node.question.offset, [then, other]);
  }

  @override
  void visitSwitchExpression(SwitchExpression node) {
    node.expression.accept(this);
    final arms = <int>[];
    for (final arm in node.cases) {
      _when(arm.guardedPattern);
      final point = _wrapped(arm.expression);
      _region(arm.offset, arm.arrow.end, point);
      arms.add(point);
    }
    _branch('switch', node.offset, arms);
  }

  @override
  void visitIfElement(IfElement node) {
    if (node.caseClause case final clause?) {
      node.expression.accept(this);
      _when(clause.guardedPattern);
      final then = _element(node.thenElement);
      final other = node.elseElement == null ? null : _element(node.elseElement!);
      _branch('if', node.offset, [?then, ?other]);
      return;
    }
    final (yes, no) = _outcomes(node.expression, enter: true);
    if (yes != null) _region(node.thenElement.offset, node.thenElement.end, yes);
    node.thenElement.accept(this);
    if (node.elseElement case final element?) {
      if (no != null) _region(element.offset, element.end, no);
      element.accept(this);
    }
    _branch('if', node.offset, [?yes, ?no]);
  }

  @override
  void visitForElement(ForElement node) {
    final exit = _forParts(node.forLoopParts);
    final body = _element(node.body);
    _branch('loop', node.offset, [?body, ?exit]);
  }

  // ----------------------------------------------- functions and initializers

  int? _body(FunctionBody body) {
    final savedSlot = _slot, savedAssert = _assert;
    _slot = null;
    _assert = false;
    final point = switch (body) {
      BlockFunctionBody() => _block(body.block),
      ExpressionFunctionBody() => _wrapped(body.expression, fresh: true),
      _ => null,
    };
    _slot = savedSlot;
    _assert = savedAssert;
    return point;
  }

  void _function(String name, int start, FunctionBody body, FormalParameterList? parameters) {
    _quiet(parameters);
    final point = _body(body);
    if (point == null) return;
    _starts.add((start, point));
    map.functions.add(Function_(name, _line(start), point));
    _region(start, body.offset, point);
  }

  @override
  void visitFunctionDeclaration(FunctionDeclaration node) =>
      _function(node.name.lexeme, node.name.offset, node.functionExpression.body, node.functionExpression.parameters);

  @override
  void visitFunctionExpression(FunctionExpression node) =>
      _function('<closure>', node.offset, node.body, node.parameters);

  @override
  void visitMethodDeclaration(MethodDeclaration node) =>
      _function(node.name.lexeme, node.name.offset, node.body, node.parameters);

  void _initializers(List<ConstructorInitializer> initializers) {
    for (final initializer in initializers) {
      switch (initializer) {
        case ConstructorFieldInitializer():
          _wrapped(initializer.expression, fresh: true);
        case AssertInitializer():
          final saved = _assert;
          _assert = true;
          initializer.visitChildren(this);
          _assert = saved;
        default:
          final saved = _slot;
          _slot = _SharedSlot(shared);
          initializer.visitChildren(this);
          _slot = saved;
      }
    }
  }

  @override
  void visitConstructorDeclaration(ConstructorDeclaration node) {
    if (node.constKeyword != null) return _unmeasured('const constructor');
    if (node.externalKeyword != null || node.redirectedConstructor != null) return;
    for (final initializer in node.initializers) {
      if (initializer is RedirectingConstructorInvocation) return _redirecting(node, initializer);
    }
    _initializers(node.initializers);
    final body = node.body;
    // The node itself starts with its documentation.
    final start = node.firstTokenAfterCommentAndMetadata.offset;
    if (body is! EmptyFunctionBody) return _function(node.name?.lexeme ?? 'new', start, body, node.parameters);
    if (node.factoryKeyword != null) return;
    final point = _point();
    edits.replace(body.semicolon.offset, body.semicolon.end, '{${_hit(point)}}');
    map.functions.add(Function_(node.name?.lexeme ?? 'new', _line(start), point));
    _region(start, node.end, point);
    _starts.add((start, point));
    _quiet(node.parameters);
  }

  /// Such a constructor has no body. Its first argument is evaluated whenever
  /// it is called, so the probe goes there.
  void _redirecting(ConstructorDeclaration node, RedirectingConstructorInvocation call) {
    final arguments = call.argumentList.arguments;
    if (arguments.isEmpty) return _unmeasured('redirecting constructor without arguments');
    final saved = _slot;
    _slot = _SharedSlot(shared);
    final point = _wrapped(arguments.first.argumentExpression);
    for (final argument in arguments.skip(1)) {
      argument.argumentExpression.accept(this);
    }
    _slot = saved;
    final start = node.firstTokenAfterCommentAndMetadata.offset;
    map.functions.add(Function_(node.name?.lexeme ?? 'new', _line(start), point));
    _region(start, node.end, point);
    _starts.add((start, point));
    _quiet(node.parameters);
  }

  @override
  void visitPrimaryConstructorBody(PrimaryConstructorBody node) {
    if (node.declaration?.constKeyword != null) return _unmeasured('const constructor');
    _initializers(node.initializers);
    if (node.body is! EmptyFunctionBody) {
      _function('new', node.firstTokenAfterCommentAndMetadata.offset, node.body, null);
    }
  }

  void _class(AstNode node, {required bool constant}) {
    final saved = _constClass;
    _constClass = constant;
    node.visitChildren(this);
    _constClass = saved;
  }

  static bool _hasConst(List<ClassMember> members) =>
      members.any((member) => member is ConstructorDeclaration && member.constKeyword != null);

  @override
  void visitClassDeclaration(ClassDeclaration node) {
    final name = node.namePart;
    _class(node,
        constant: _hasConst(node.body.members) || name is PrimaryConstructorDeclaration && name.constKeyword != null);
  }

  @override
  void visitEnumDeclaration(EnumDeclaration node) => _class(node, constant: true);

  @override
  void visitMixinDeclaration(MixinDeclaration node) => _class(node, constant: false);

  @override
  void visitExtensionDeclaration(ExtensionDeclaration node) => _class(node, constant: false);

  @override
  void visitExtensionTypeDeclaration(ExtensionTypeDeclaration node) => _class(node, constant: false);

  @override
  void visitFieldDeclaration(FieldDeclaration node) {
    if (node.fields.isConst) return;
    if (!node.isStatic && _constClass) {
      if (node.fields.variables.any((variable) => variable.initializer != null)) {
        _unmeasured('field of a class with a const constructor');
      }
      return;
    }
    _variables(node.fields);
  }

  @override
  void visitTopLevelVariableDeclaration(TopLevelVariableDeclaration node) {
    if (!node.variables.isConst) _variables(node.variables);
  }

  void _variables(VariableDeclarationList list) {
    for (final variable in list.variables) {
      if (variable.initializer case final value?) {
        _region(variable.offset, variable.end, _wrapped(value, fresh: true));
      }
    }
  }

  // ------------------------------------------------------ constant contexts

  @override
  void visitVariableDeclarationList(VariableDeclarationList node) {
    if (!node.isConst) node.visitChildren(this);
  }

  @override
  void visitInstanceCreationExpression(InstanceCreationExpression node) {
    if (node.keyword?.keyword != Keyword.CONST) node.visitChildren(this);
  }

  @override
  void visitDotShorthandConstructorInvocation(DotShorthandConstructorInvocation node) {
    if (node.constKeyword == null) node.visitChildren(this);
  }

  @override
  void visitListLiteral(ListLiteral node) {
    if (node.constKeyword == null) node.visitChildren(this);
  }

  @override
  void visitSetOrMapLiteral(SetOrMapLiteral node) {
    if (node.constKeyword == null) node.visitChildren(this);
  }

  @override
  void visitRecordLiteral(RecordLiteral node) {
    if (node.constKeyword == null) node.visitChildren(this);
  }

  @override
  void visitAnnotation(Annotation node) {}

  @override
  void visitFormalParameterDefaultClause(FormalParameterDefaultClause node) {}

  @override
  void visitFormalParameterList(FormalParameterList node) {}

  @override
  void visitEnumConstantDeclaration(EnumConstantDeclaration node) {}

  @override
  void visitConstantPattern(ConstantPattern node) {}

  @override
  void visitRelationalPattern(RelationalPattern node) {}

  @override
  void visitMapPatternEntry(MapPatternEntry node) {}
}
