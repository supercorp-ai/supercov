import SwiftIfConfig
import SwiftSyntax

/// A change that a test should notice: where it is, what stands there instead, and what became of it in this build.
struct Mutant: Encodable {
  let start, end: Int
  let name, text: String
  /// The mark that says its code ran. A mutant's own number is its place in the file's list.
  var by: Int
  /// Whether it is in the build, and if not, whether it is itself what the compiler refused.
  var placed = true
  var refused = false
  /// A change to a guard condition can let invalid input through.
  var guarded: Bool?
}

/// Finds the mutants of one file, and puts every one of them into it, each behind a test of its number.
///
/// A change is copied together with the smallest piece of code around it that Swift can choose between at run time:
/// `item`: `if __sc_m(1) { changed statement } else { statement }`, which also serves as an expression after `=`,
/// `return` or alone in a body, and lets the compiler check each copy on its own;
/// `choice`: `(__sc_m(1) ? (changed) : original)` where only an expression fits, such as a condition.
///
/// A mutant has the same number whatever the compiler refuses, so the list of a run is that of its mutants' build too.
final class Mutants: SyntaxVisitor {
  enum Style: String { case item, choice }
  struct Change {
    let range: Range<Int>
    let text: String
    let name: String
    let guarded: Bool?
    var key: String { "m:\(range.lowerBound):\(range.upperBound):\(name)" }
  }
  struct Root {
    let style: Style
    let range: Range<Int>
    var changes: [Change]
  }

  var edits: Edits
  private(set) var found: [Mutant] = []
  private var roots: [String: Root] = [:]
  private var functions: [Range<Int>] = []
  /// The bodies where the compiler takes no edit.
  private var closed: [Range<Int>] = []
  /// Range swaps set aside on a retry. The compiler did not single them out.
  private var withheld = Set<Int>()
  private let source: [UInt8]
  private let config: any BuildConfiguration
  private let skip: Set<String>

  init(source: [UInt8], config: any BuildConfiguration, skip: Set<String>) {
    self.source = source
    self.config = config
    self.skip = skip
    edits = Edits(skip: skip)
    super.init(viewMode: .sourceAccurate)
  }

  /// Turns what was found into edits: outer pieces first, so that they stay around inner ones.
  func finish() {
    for body in functions {
      guard let group = bodyGroup(body) else { closed.append(body); continue }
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

  /// Swapping ..< with ... changes the type of the range. In a generic
  /// closure Swift can diagnose a different return, even a plain return nil.
  /// Before losing the whole body, try its other changes together once.
  private func bodyGroup(_ body: Range<Int>) -> Int? {
    let key = "f:\(body.lowerBound)"
    if let group = edits.group(key) { return group }
    var ranges: [Int] = []
    var other = false
    for root in roots.values where body.lowerBound <= root.range.lowerBound && root.range.upperBound <= body.upperBound {
      for change in root.changes where !skip.contains(change.key) {
        if change.name == "SwapRangeOperator" { ranges.append(change.range.lowerBound) }
        else { other = true }
      }
    }
    guard other, !ranges.isEmpty, let group = edits.group(key + ":without-ranges") else { return nil }
    withheld.formUnion(ranges)
    return group
  }

  private func place(_ root: Root) {
    let first = found.count
    let changes = root.changes.sorted { ($0.range.lowerBound, $0.name) < ($1.range.lowerBound, $1.name) }
    found += changes.enumerated().map { at, change in Mutant(start: change.range.lowerBound, end: change.range.upperBound, name: change.name, text: change.text, by: first + at, refused: skip.contains(change.key), guarded: change.guarded) }
    let live = changes.indices.filter { !found[first + $0].refused && !withheld.contains(changes[$0].range.lowerBound) }
    let at = "\(root.range.lowerBound):\(root.range.upperBound)"
    // A piece that cannot be chosen as a statement may still be as an expression.
    let style = skip.contains("r:\(at)") ? .choice : root.style
    let within = closed.contains { $0.lowerBound <= root.range.lowerBound && root.range.upperBound <= $0.upperBound }
    guard !live.isEmpty, !within, let whole = edits.group((style == .item ? "r:" : "R:") + at) else {
      for index in changes.indices { found[first + index].placed = false }
      return
    }
    for index in changes.indices where !live.contains(index) { found[first + index].placed = false }

    var open: [Part] = style == .choice ? [.text("(")] : []
    for index in live {
      let change = changes[index], number = first + index
      guard let group = edits.group(change.key) else { continue }
      let copy = String(decoding: source[root.range.lowerBound..<change.range.lowerBound] + Array(change.text.utf8) + source[change.range.upperBound..<root.range.upperBound], as: UTF8.self)
      let body: [Part] = [.begin(group), .text(copy), .end(group)]
      if style == .choice {
        open += [.text("__sc_m("), .id(number, 1), .text(") ? (")] + body + [.text(") : ")]
        continue
      }
      // The first number of a piece stands for all of them: one mark and one comparison when none is on.
      if live.count == 1 {
        open += [.text("if __sc_m("), .id(number, 1), .text(") { ")] + body + [.text(" } else { ")]
        continue
      }
      found[number].by = first
      if index == live.first { open += [.text("if __sc_r("), .id(first, 1), .text(", \(changes.count)) { ")] }
      if index != live.last { open += [.text("if __sc_is("), .id(number, 1), .text(") { ")] + body + [.text(" } else ")] } else { open += [.text("{ ")] + body + [.text(" } } else { ")] }
    }
    edits.wrap(root.range, whole, open, [.text(style == .item ? " }" : ")")])
  }

  // MARK: What to change

  /// Stop at the body of the guard or of a closure inside its condition.
  private func inGuard(_ node: some SyntaxProtocol) -> Bool? {
    var at = node.parent
    while let here = at {
      if here.is(CodeBlockSyntax.self) || here.is(ClosureExprSyntax.self) { break }
      if here.is(ConditionElementListSyntax.self) && here.parent?.is(GuardStmtSyntax.self) == true { return true }
      at = here.parent
    }
    return nil
  }

  private func add(_ node: some SyntaxProtocol, _ text: String, _ name: String, in style: (Style, Range<Int>)?) {
    guard let (style, range) = style else { return }
    let key = "\(style.rawValue):\(range.lowerBound):\(range.upperBound)"
    roots[key, default: Root(style: style, range: range, changes: [])].changes.append(Change(range: node.range, text: text, name: name, guarded: inGuard(node)))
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
      if let (style, root) = root(Syntax(node), connector: false) {
        let key = "\(style.rawValue):\(root.lowerBound):\(root.upperBound)"
        roots[key, default: Root(style: style, range: root, changes: [])].changes.append(Change(range: range, text: other + middle + then, name: "SwapTernary", guarded: inGuard(node)))
      }
    }
    return .visitChildren
  }

  override func visit(_ node: BooleanLiteralExprSyntax) -> SyntaxVisitorContinueKind {
    // In a `case` it is what makes the cases complete.
    var at = node.parent
    while let here = at, here.is(ExprSyntax.self) || here.is(LabeledExprSyntax.self) || here.is(LabeledExprListSyntax.self) || here.is(ExpressionPatternSyntax.self) || here.is(TuplePatternElementSyntax.self) || here.is(TuplePatternElementListSyntax.self) || here.is(TuplePatternSyntax.self) { at = here.parent }
    if at?.is(SwitchCaseItemSyntax.self) == true { return .skipChildren }
    // A loop on `true` is what tells the compiler that nothing runs after it.
    if let element = node.parent?.as(ConditionElementSyntax.self), element.parent?.parent?.is(WhileStmtSyntax.self) == true { return .skipChildren }
    add(node, node.literal.text == "true" ? "false" : "true", "SwapBooleanLiteral", in: root(Syntax(node), connector: false))
    return .skipChildren
  }

  override func visit(_ node: CodeBlockItemListSyntax) -> SyntaxVisitorContinueKind {
    guard let owner = node.parent else { return .visitChildren }
    let holder = owner.is(CodeBlockSyntax.self) ? owner.parent ?? owner : owner
    let removable: Bool
    if let around = holder.as(IfExprSyntax.self).map(ExprSyntax.init) ?? holder.parent?.parent?.as(SwitchExprSyntax.self).map(ExprSyntax.init), around.isGiven { return .visitChildren }
    if let function = holder.as(FunctionDeclSyntax.self) { removable = !(node.count == 1 && function.signature.returnClause != nil) }
    else if holder.is(ClosureExprSyntax.self) { removable = node.count > 1 }
    else { removable = holder.is(ForStmtSyntax.self) || holder.is(GuardStmtSyntax.self) || holder.is(WhileStmtSyntax.self) || holder.is(RepeatStmtSyntax.self) || holder.is(DoStmtSyntax.self) || holder.is(IfExprSyntax.self) || holder.is(InitializerDeclSyntax.self) || holder.is(DeferStmtSyntax.self) || holder.is(SwitchCaseSyntax.self) || holder.is(CatchClauseSyntax.self) || holder.is(DeinitializerDeclSyntax.self) || (holder.as(AccessorDeclSyntax.self).map { $0.accessorSpecifier.text != "get" } ?? false) }
    guard removable else { return .visitChildren }
    for item in node {
      guard let expr = item.expression, !expr.isDelegation, let call = Self.call(expr), !["print", "precondition", "assert"].contains(call.calledExpression.trimmedDescription), !project.never.contains(call.name ?? "") else { continue }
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

  private func body(_ block: (some SyntaxProtocol)?) -> SyntaxVisitorContinueKind {
    guard let block else { return .visitChildren }
    functions.append(block.range)
    return .visitChildren
  }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }
  override func visit(_ node: InitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }
  override func visit(_ node: DeinitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }
  override func visit(_ node: AccessorBlockSyntax) -> SyntaxVisitorContinueKind {
    if case .getter = node.accessors { return body(node) }
    return .visitChildren
  }
  override func visit(_ node: AccessorDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }

  override func visit(_ node: MemberBlockItemSyntax) -> SyntaxVisitorContinueKind { node.decl.isUnavailable ? .skipChildren : .visitChildren }
  override func visit(_ node: CodeBlockItemSyntax) -> SyntaxVisitorContinueKind {
    if case .decl(let decl) = node.item, decl.isUnavailable { return .skipChildren }
    return .visitChildren
  }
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
  /// Whether a public function may hand a probe to another module.
  private(set) var shown = false
  override func visit(_ node: FunctionParameterSyntax) -> SyntaxVisitorContinueKind {
    if node.defaultValue?.hasClosure == true { shown = true }
    return .visitChildren
  }
}
