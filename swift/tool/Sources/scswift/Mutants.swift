import SwiftIfConfig
import SwiftSyntax

/// Puts every mutant of one file into it, each behind a test of its number.
///
/// A change is copied together with the smallest piece of code around it that
/// Swift can choose between at run time:
/// `item`: `if __sc_m(1) { changed statement } else { statement }`, which also
/// serves as an expression after `=`, `return` or alone in a body, and lets
/// the compiler check each copy on its own;
/// `choice`: `(__sc_m(1) ? (changed) : original)` where only an expression
/// fits, such as a condition.
///
/// Record: `M <span> <number> <reach> <operator> <style> <before> <after>`.
final class Mutants: SyntaxVisitor {
  enum Style: String { case item, choice }
  struct Change {
    let range: Range<Int>
    let text: String
    let name: String
    var key: String { "m:\(range.lowerBound):\(range.upperBound):\(name)" }
  }
  struct Root {
    let style: Style
    let range: Range<Int>
    var changes: [Change]
  }

  var edits: Edits
  var slots = 0
  var records: [String] = []
  var bodies = 0
  private var roots: [String: Root] = [:]
  private var functions: [Range<Int>] = []
  private let source: [UInt8]
  private let lines: Lines
  private let config: any BuildConfiguration
  private let names: Set<String>
  private let skip: Set<String>

  init(source: [UInt8], lines: Lines, config: any BuildConfiguration, names: Set<String>, skip: Set<String>) {
    self.source = source
    self.lines = lines
    self.config = config
    self.names = names
    self.skip = skip
    edits = Edits(skip: skip)
    super.init(viewMode: .sourceAccurate)
  }

  /// Turns what was found into edits: outer pieces first, so that they stay around inner ones.
  func finish() {
    for body in functions {
      guard let group = edits.group("f:\(body.lowerBound)") else { continue }
      edits.before(body.lowerBound, [.begin(group)])
      edits.after(body.upperBound, [.end(group)])
    }
    let ordered = roots.values.sorted {
      if $0.range.lowerBound != $1.range.lowerBound { return $0.range.lowerBound < $1.range.lowerBound }
      if $0.range.upperBound != $1.range.upperBound { return $0.range.upperBound > $1.range.upperBound }
      return $0.style == .item && $1.style != .item
    }
    for root in ordered { place(root) }
  }

  private func place(_ root: Root) {
    let changes = root.changes.filter { !skip.contains($0.key) }.sorted { ($0.range.lowerBound, $0.name) < ($1.range.lowerBound, $1.name) }
    let where_ = "\(root.range.lowerBound):\(root.range.upperBound)"
    guard !changes.isEmpty, !skip.contains("R:\(where_)") else { return }
    let style = skip.contains("r:\(where_)") ? .choice : root.style
    guard let whole = edits.group((style == root.style ? "r:" : "R:") + where_) else { return place(root, choice: changes, where_) }
    write(root, changes, style, whole)
  }

  private func place(_ root: Root, choice changes: [Change], _ where_: String) {
    guard let whole = edits.group("R:\(where_)") else { return }
    write(root, changes, .choice, whole)
  }

  private func write(_ root: Root, _ changes: [Change], _ style: Style, _ whole: Int) {
    // The first number of a piece stands for all of them: one mark and one comparison when none is on.
    let first = slots
    slots += changes.count
    var open: [Part] = []
    if style == .choice { open.append(.text("(")) }
    for (at, change) in changes.enumerated() {
      guard let group = edits.group(change.key) else { continue }
      let copy = String(decoding: source[root.range.lowerBound..<change.range.lowerBound] + Array(change.text.utf8) + source[change.range.upperBound..<root.range.upperBound], as: UTF8.self)
      switch style {
      case .item:
        if changes.count == 1 { open += [.text("if __sc_m("), .id(first), .text(") { ")] }
        else if at == 0 { open += [.text("if __sc_r("), .id(first), .text(", \(changes.count)) { if __sc_is("), .id(first), .text(") { ")] }
        else if at < changes.count - 1 { open += [.text(" else if __sc_is("), .id(first + at), .text(") { ")] }
        else { open += [.text(" else { ")] }
        open += [.begin(group), .text(copy), .end(group), .text(" }")]
        if at == changes.count - 1 { open.append(.text(changes.count == 1 ? " else { " : " } else { ")) }
      case .choice:
        open += [.text(at == 0 ? "__sc_m(" : "__sc_m("), .id(first + at), .text(") ? ("), .begin(group), .text(copy), .end(group), .text(") : ")]
      }
      let before = String(decoding: source[change.range], as: UTF8.self)
      records.append("M \(lines.span(change.range)) \(first + at) \(style == .item ? first : first + at) \(change.name) \(style.rawValue) \(quoted(before)) \(quoted(change.text))")
    }
    edits.wrap(root.range, whole, open, [.text(style == .item ? " }" : ")")])
  }

  private func quoted(_ text: String) -> String {
    text.isEmpty ? "-" : String(text.prefix(80)).split(whereSeparator: \.isWhitespace).joined(separator: "·")
  }

  // MARK: What to change

  private func add(_ node: some SyntaxProtocol, _ text: String, _ name: String, in style: (Style, Range<Int>)?) {
    guard names.contains(name), let (style, range) = style else { return }
    let key = "\(style.rawValue):\(range.lowerBound):\(range.upperBound)"
    roots[key, default: Root(style: style, range: range, changes: [])].changes.append(Change(range: node.range, text: text, name: name))
  }

  private static let negations = ["==": "!=", "!=": "==", ">=": "<", "<=": ">", ">": "<=", "<": ">="]
  private static let boundaries = [">=": ">", "<=": "<", ">": ">=", "<": "<="]
  private static let arithmetic = ["+": "-", "-": "+", "*": "/", "/": "*", "+=": "-=", "-=": "+=", "*=": "/=", "/=": "*="]

  override func visit(_ node: InfixOperatorExprSyntax) -> SyntaxVisitorContinueKind {
    guard let op = node.operator.as(BinaryOperatorExprSyntax.self)?.operator else { return .visitChildren }
    let around = root(Syntax(node), connector: op.text == "&&" || op.text == "||")
    if let text = Self.negations[op.text] { add(op, text, "RelationalOperatorReplacement", in: around) }
    if let text = Self.boundaries[op.text] { add(op, text, "ConditionalBoundaryReplacement", in: around) }
    if let text = Self.arithmetic[op.text] { add(op, text, "ArithmeticOperatorReplacement", in: around) }
    if op.text == "&&" || op.text == "||" { add(op, op.text == "&&" ? "||" : "&&", "ChangeLogicalConnector", in: around) }
    if op.text == "..." || op.text == "..<" { add(op, op.text == "..." ? "..<" : "...", "SwapRangeOperator", in: around) }
    return .visitChildren
  }

  override func visit(_ node: TernaryExprSyntax) -> SyntaxVisitorContinueKind {
    let then = String(decoding: source[node.thenExpression.range], as: UTF8.self), other = String(decoding: source[node.elseExpression.range], as: UTF8.self)
    if then != other {
      let range = node.thenExpression.start..<node.elseExpression.stop
      let middle = String(decoding: source[node.thenExpression.stop..<node.elseExpression.start], as: UTF8.self)
      if let (style, root) = root(Syntax(node), connector: false), names.contains("SwapTernary") {
        let key = "\(style.rawValue):\(root.lowerBound):\(root.upperBound)"
        roots[key, default: Root(style: style, range: root, changes: [])].changes.append(Change(range: range, text: other + middle + then, name: "SwapTernary"))
      }
    }
    return .visitChildren
  }

  override func visit(_ node: BooleanLiteralExprSyntax) -> SyntaxVisitorContinueKind {
    // A loop on `true` is what tells the compiler that nothing runs after it.
    if let element = node.parent?.as(ConditionElementSyntax.self), element.parent?.parent?.is(WhileStmtSyntax.self) == true { return .skipChildren }
    add(node, node.literal.text == "true" ? "false" : "true", "SwapBooleanLiteral", in: root(Syntax(node), connector: false))
    return .skipChildren
  }

  override func visit(_ node: CodeBlockItemListSyntax) -> SyntaxVisitorContinueKind {
    guard names.contains("RemoveSideEffects"), let owner = node.parent else { return .visitChildren }
    let holder = owner.is(CodeBlockSyntax.self) ? owner.parent ?? owner : owner
    let removable: Bool
    if let around = holder.as(IfExprSyntax.self).map(ExprSyntax.init) ?? holder.parent?.parent?.as(SwitchExprSyntax.self).map(ExprSyntax.init), around.isGiven { return .visitChildren }
    if let function = holder.as(FunctionDeclSyntax.self) { removable = !(node.count == 1 && function.signature.returnClause != nil) }
    else if holder.is(ClosureExprSyntax.self) { removable = node.count > 1 }
    else { removable = holder.is(ForStmtSyntax.self) || holder.is(GuardStmtSyntax.self) || holder.is(WhileStmtSyntax.self) || holder.is(RepeatStmtSyntax.self) || holder.is(DoStmtSyntax.self) || holder.is(IfExprSyntax.self) || holder.is(InitializerDeclSyntax.self) || holder.is(DeferStmtSyntax.self) || holder.is(SwitchCaseSyntax.self) || holder.is(CatchClauseSyntax.self) || holder.is(DeinitializerDeclSyntax.self) || (holder.as(AccessorDeclSyntax.self).map { $0.accessorSpecifier.text != "get" } ?? false) }
    guard removable else { return .visitChildren }
    for item in node {
      guard let expr = item.expression, !expr.isDelegation, let call = Self.call(expr), !["print", "fatalError", "preconditionFailure", "exit", "abort", "precondition", "assert"].contains(call.calledExpression.trimmedDescription) else { continue }
      add(item.item, "", "RemoveSideEffects", in: (.item, item.item.range))
    }
    return .visitChildren
  }

  private static func call(_ expr: ExprSyntax) -> FunctionCallExprSyntax? {
    if let call = expr.as(FunctionCallExprSyntax.self) { return call }
    if let inner = expr.as(TryExprSyntax.self) { return call(inner.expression) }
    if let inner = expr.as(AwaitExprSyntax.self) { return call(inner.expression) }
    if let infix = expr.as(InfixOperatorExprSyntax.self), infix.operator.is(AssignmentExprSyntax.self), infix.leftOperand.is(DiscardAssignmentExprSyntax.self) { return call(infix.rightOperand) }
    return nil
  }

  // MARK: What to copy

  /// The piece of code to choose between for a change at `node`, or nothing
  /// where no choice can be made at run time, such as in a stored property.
  private func root(_ node: Syntax, connector: Bool) -> (Style, Range<Int>)? {
    var at = node
    var truth: Syntax? = nil, chain: Syntax? = nil, sum: Syntax? = nil
    while let parent = at.parent {
      if truth == nil, Self.isTruth(at) { truth = at }
      if Self.isLogical(at) { chain = at }
      if at.is(InfixOperatorExprSyntax.self), !Self.isTruth(at), !Self.isRange(at), truth == nil { sum = at }
      let small = connector ? chain ?? at : truth ?? at
      if parent.is(ConditionElementSyntax.self) || parent.is(WhereClauseSyntax.self) || parent.is(RepeatStmtSyntax.self) { return (.choice, bare(small)) }
      if let choice = parent.as(SwitchExprSyntax.self), choice.subject.id == at.as(ExprSyntax.self)?.id { return (.choice, bare(connector ? small : truth ?? at)) }
      if let loop = parent.as(ForStmtSyntax.self), loop.sequence.id == at.as(ExprSyntax.self)?.id, let piece = truth ?? sum, !Self.isRange(node) { return (.choice, bare(piece)) }
      if let initializer = parent.as(InitializerClauseSyntax.self) {
        guard let holder = initializer.parent else { return nil }
        if holder.is(OptionalBindingConditionSyntax.self) || holder.is(MatchingPatternConditionSyntax.self) { return (.choice, bare(truth ?? at)) }
        guard holder.is(PatternBindingSyntax.self), let variable = holder.parent?.parent?.as(VariableDeclSyntax.self), variable.parent?.is(CodeBlockItemSyntax.self) == true, !Self.topLevel(variable) else { return nil }
        return (variable.modifiers.contains { $0.name.text == "async" } ? .choice : .item, at.range)
      }
      if let item = parent.as(CodeBlockItemSyntax.self) {
        if Self.topLevel(item) { return nil }
        guard let expr = item.expression, !expr.isBranching else { return (.item, item.item.range) }
        // Inside a builder an `if` would be content of its own.
        if let items = item.parent?.as(CodeBlockItemListSyntax.self), items.count > 1, !expr.isAssignment, Body.around(item).mayBuild { return (.choice, bare(Syntax(expr))) }
        return (.item, item.item.range)
      }
      if parent.is(MemberBlockSyntax.self) || parent.is(AttributeSyntax.self) || parent.is(FunctionParameterSyntax.self) || parent.is(EnumCaseElementSyntax.self) || parent.is(SourceFileSyntax.self) { return nil }
      at = parent
    }
    return nil
  }

  private static func topLevel(_ node: some SyntaxProtocol) -> Bool {
    var at = node.parent
    while let here = at {
      if here.is(SourceFileSyntax.self) { return true }
      if here.is(CodeBlockSyntax.self) || here.is(ClosureExprSyntax.self) || here.is(AccessorBlockSyntax.self) || here.is(SwitchCaseSyntax.self) { return false }
      at = here.parent
    }
    return true
  }

  /// `try` and `await` stay in front: they may not follow a `?`.
  private func bare(_ node: Syntax) -> Range<Int> {
    if let inner = node.as(TryExprSyntax.self) { return bare(Syntax(inner.expression)) }
    if let inner = node.as(AwaitExprSyntax.self) { return bare(Syntax(inner.expression)) }
    if let inner = node.as(UnsafeExprSyntax.self) { return bare(Syntax(inner.expression)) }
    return node.range
  }

  private static func name(_ node: Syntax) -> String? { node.as(InfixOperatorExprSyntax.self)?.operator.as(BinaryOperatorExprSyntax.self)?.operator.text }
  private static func isLogical(_ node: Syntax) -> Bool { name(node).map { $0 == "&&" || $0 == "||" } ?? false }
  private static func isRange(_ node: Syntax) -> Bool { name(node).map { $0 == "..." || $0 == "..<" } ?? false }
  private static func isTruth(_ node: Syntax) -> Bool {
    if let op = name(node) { return ["==", "!=", "<", "<=", ">", ">=", "===", "!==", "&&", "||"].contains(op) }
    if let parent = node.parent, isLogical(parent), node.is(FunctionCallExprSyntax.self) || node.is(BooleanLiteralExprSyntax.self) || node.is(DeclReferenceExprSyntax.self) { return true }
    return node.as(PrefixOperatorExprSyntax.self)?.operator.text == "!"
  }

  // MARK: What to leave alone

  private func body(_ node: some SyntaxProtocol, _ attributes: AttributeListSyntax?, _ block: (some SyntaxProtocol)?) -> SyntaxVisitorContinueKind {
    if let attributes, copied(attributes) { return .skipChildren }
    guard let block else { return .visitChildren }
    if skip.contains("f:\(block.start)") { return .skipChildren }
    functions.append(block.range)
    return .visitChildren
  }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind { body(node, node.attributes, node.body) }
  override func visit(_ node: InitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(node, node.attributes, node.body) }
  override func visit(_ node: DeinitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(node, nil, node.body) }
  override func visit(_ node: VariableDeclSyntax) -> SyntaxVisitorContinueKind { copied(node.attributes) ? .skipChildren : .visitChildren }
  override func visit(_ node: SubscriptDeclSyntax) -> SyntaxVisitorContinueKind { copied(node.attributes) ? .skipChildren : .visitChildren }
  override func visit(_ node: AccessorBlockSyntax) -> SyntaxVisitorContinueKind {
    if case .getter = node.accessors { return body(node, nil, node) }
    return .visitChildren
  }
  override func visit(_ node: AccessorDeclSyntax) -> SyntaxVisitorContinueKind { body(node, nil, node.body) }

  override func visit(_ node: IfConfigDeclSyntax) -> SyntaxVisitorContinueKind {
    let active = node.activeClause(in: config).clause
    for clause in node.clauses where clause.id == active?.id {
      if let elements = clause.elements { walk(elements) }
    }
    return .skipChildren
  }
  override func visit(_ node: MacroExpansionExprSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: MacroExpansionDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: AttributeSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
}
