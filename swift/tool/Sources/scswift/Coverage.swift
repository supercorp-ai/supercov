import SwiftIfConfig
import SwiftSyntax

/// A boolean expression as its conditions. A condition owns two slots: `slot`
/// is set when it was false and `slot + 1` when it was true.
indirect enum Logic {
  case leaf(Int)
  case not(Logic)
  case and(Logic, Logic)
  case or(Logic, Logic)
  /// A literal, or a condition that has no probe.
  case unknown

  /// The slots whose hit means the expression came out as `value`. Short
  /// circuits make this exact: each condition's outcome fixes what is next.
  func exits(_ value: Bool) -> [Int]? {
    switch self {
    case .leaf(let slot): return [slot + (value ? 1 : 0)]
    case .not(let inner): return inner.exits(!value)
    case .and(let left, let right): return value ? right.exits(true) : both(left.exits(false), right.exits(false))
    case .or(let left, let right): return value ? both(left.exits(true), right.exits(true)) : right.exits(false)
    case .unknown: return nil
    }
  }
  private func both(_ a: [Int]?, _ b: [Int]?) -> [Int]? { a.flatMap { a in b.map { a + $0 } } }

  /// The slots whose hit means the expression was looked at at all.
  var entry: [Int]? {
    switch self {
    case .leaf(let slot): return [slot, slot + 1]
    case .not(let inner): return inner.entry
    case .and(let left, _), .or(let left, _): return left.entry
    case .unknown: return nil
    }
  }

  var leaves: Int {
    switch self {
    case .leaf: return 1
    case .not(let inner): return inner.leaves
    case .and(let left, let right), .or(let left, let right): return left.leaves + right.leaves
    case .unknown: return 0
    }
  }

  var text: String {
    switch self {
    case .leaf(let slot): return "\(slot)"
    case .not(let inner): return "!(\(inner.text))"
    case .and(let left, let right): return "(\(left.text)&\(right.text))"
    case .or(let left, let right): return "(\(left.text)|\(right.text))"
    case .unknown: return "?"
    }
  }
}

/// Puts coverage probes into one file, on the lines that are there.
///
/// Records, slots counted from the file's own zero:
/// `S <span> <slots>` a statement, `R <span> <slots>` a part of one that runs
/// on its own terms, `B <span> <kind> <slots>` one side of a branch,
/// `D <span> <logic>` a decision, `N <span> <slots> <name>` a function.
/// `*` stands for every probe inside the span.
final class Coverage: SyntaxVisitor {
  var edits: Edits
  var slots = 0
  var records: [String] = []
  private let lines: Lines
  private let config: any BuildConfiguration
  private var decided: Set<SyntaxIdentifier> = []
  private var guards: [SyntaxIdentifier: Int] = [:]

  init(lines: Lines, config: any BuildConfiguration, skip: Set<String>) {
    self.lines = lines
    self.config = config
    edits = Edits(skip: skip)
    super.init(viewMode: .sourceAccurate)
  }

  private func slot(_ count: Int = 1) -> Int { defer { slots += count }; return slots }
  private func record(_ kind: String, _ range: Range<Int>, _ rest: String) { records.append("\(kind) \(lines.span(range)) \(rest)") }
  private func list(_ slots: [Int]) -> String { slots.map(String.init).joined(separator: ",") }

  // MARK: Blocks

  override func visit(_ node: CodeBlockItemListSyntax) -> SyntaxVisitorContinueKind {
    guard let parent = node.parent, !parent.is(SourceFileSyntax.self), !topLevel(node) else { return .visitChildren }
    block(node, owner: parent)
    return .visitChildren
  }

  /// Statements of a script, `#if` around them or not, are not in any body.
  private func topLevel(_ node: CodeBlockItemListSyntax) -> Bool {
    var at = node.parent
    while let here = at, here.is(IfConfigClauseSyntax.self) || here.is(IfConfigClauseListSyntax.self) || here.is(IfConfigDeclSyntax.self) || here.is(CodeBlockItemSyntax.self) || here.is(CodeBlockItemListSyntax.self) { at = here.parent }
    return at?.is(SourceFileSyntax.self) ?? true
  }

  private func block(_ items: CodeBlockItemListSyntax, owner: Syntax) {
    let single = items.count == 1 && value(owner)
    var current: [Int]? = nil
    var first: String? = nil
    for item in items {
      if case .decl(let decl) = item.item, !decl.is(VariableDeclSyntax.self), !decl.is(IfConfigDeclSyntax.self), !decl.is(MacroExpansionDeclSyntax.self) { continue }
      if case .decl(let decl) = item.item, decl.is(IfConfigDeclSyntax.self) {
        if first == nil { first = "*" }
        if Leaves.check(item) { current = nil }
        continue
      }
      let key = "s:\(item.start)"
      if current == nil {
        if single, let expr = item.expression, !expr.isAssignment, !expr.isNever, !expr.isDelegation {
          if expr.isBranching {
            first = "*"
            record("S", item.item.range, "*")
            continue
          }
          if let group = edits.group(key) {
            let id = slot()
            edits.wrap(expr.range, group, [.text("__sc_v(__sc_h("), .id(id), .text("), ")], [.text(")")])
            current = [id]
          }
        } else if let group = edits.group(key) {
          let id = slot()
          edits.before(item.start, [.begin(group), .text("let _ = __sc_h("), .id(id), .text("); "), .end(group)])
          current = [id]
        }
      }
      let slots = current.map(list) ?? "?"
      if first == nil { first = slots }
      record("S", item.item.range, slots)
      if let guarded = item.item.as(GuardStmtSyntax.self) { guards[guarded.id] = records.count }
      if Leaves.check(item) { current = nil }
    }
    entry(owner, items, first)
  }

  /// Whether a block's only expression may be its value.
  private func value(_ owner: Syntax) -> Bool {
    if owner.is(ClosureExprSyntax.self) || owner.is(AccessorBlockSyntax.self) || owner.is(SwitchCaseSyntax.self) { return true }
    if owner.is(IfConfigClauseSyntax.self) { return true }
    guard let block = owner.as(CodeBlockSyntax.self), let parent = block.parent else { return false }
    if parent.is(IfExprSyntax.self) { return true }
    if let accessor = parent.as(AccessorDeclSyntax.self) { return accessor.accessorSpecifier.text == "get" }
    if let function = parent.as(FunctionDeclSyntax.self) {
      let type = function.signature.returnClause?.type.trimmedDescription
      return type != nil && type != "Void" && type != "()"
    }
    return false
  }

  /// Records what a block's first probe says about the thing it belongs to.
  private func entry(_ owner: Syntax, _ items: CodeBlockItemListSyntax, _ first: String?) {
    let holder = owner.is(CodeBlockSyntax.self) ? owner.parent ?? owner : owner
    var slots = first
    if slots == nil, items.isEmpty, let group = edits.group("e:\(owner.start)") {
      // An empty body still runs.
      let close = owner.as(CodeBlockSyntax.self)?.rightBrace ?? owner.as(ClosureExprSyntax.self)?.rightBrace
      if let close, !owner.is(ClosureExprSyntax.self) {
        let id = slot()
        edits.before(close.start, [.begin(group), .text("let _ = __sc_h("), .id(id), .text("); "), .end(group)])
        slots = "\(id)"
      }
    }
    let found = slots ?? "?"
    if let function = holder.as(FunctionDeclSyntax.self) { record("N", holder.range, "\(found) \(function.name.text)") }
    else if holder.is(InitializerDeclSyntax.self) { record("N", holder.range, "\(found) init") }
    else if holder.is(DeinitializerDeclSyntax.self) { record("N", holder.range, "\(found) deinit") }
    else if let accessor = holder.as(AccessorDeclSyntax.self) { record("N", holder.range, "\(found) \(accessor.accessorSpecifier.text)") }
    else if holder.is(AccessorBlockSyntax.self) { record("N", holder.range, "\(found) get") }
    else if holder.is(ClosureExprSyntax.self) { record("N", holder.range, "\(found) closure") }
    else if let branch = holder.as(IfExprSyntax.self) { record("B", owner.range, "\(branch.body.id == owner.id ? "then" : "else") \(found)") }
    else if holder.is(SwitchCaseSyntax.self) { record("B", holder.range, "case \(found)") }
    else if holder.is(GuardStmtSyntax.self) { record("B", owner.range, "guard-else \(found)") }
    else if holder.is(CatchClauseSyntax.self) { record("B", holder.range, "catch \(found)") }
    else if holder.is(ForStmtSyntax.self) { record("B", owner.range, "loop \(found)") }
  }

  // MARK: Decisions

  private func logic(_ expr: ExprSyntax) -> Logic {
    decided.insert(expr.id)
    if let infix = expr.as(InfixOperatorExprSyntax.self), let op = infix.operator.as(BinaryOperatorExprSyntax.self)?.operator.text, op == "&&" || op == "||" {
      let left = logic(infix.leftOperand), right = logic(infix.rightOperand)
      if let slots = right.entry { record("R", infix.rightOperand.range, list(slots)) }
      return op == "&&" ? .and(left, right) : .or(left, right)
    }
    if let tuple = expr.as(TupleExprSyntax.self), tuple.elements.count == 1, let only = tuple.elements.first, only.label == nil { return logic(only.expression) }
    if let prefix = expr.as(PrefixOperatorExprSyntax.self), prefix.operator.text == "!" { return .not(logic(prefix.expression)) }
    if let inner = expr.as(TryExprSyntax.self), inner.questionOrExclamationMark == nil, joined(inner.expression) { return logic(inner.expression) }
    if let inner = expr.as(AwaitExprSyntax.self), joined(inner.expression) { return logic(inner.expression) }
    if expr.is(BooleanLiteralExprSyntax.self) { return .unknown }
    guard let group = edits.group("c:\(expr.start):\(expr.stop)") else { return .unknown }
    let id = slot(2)
    edits.wrap(expr.range, group, [.text("__sc_c("), .id(id), .text(", ")], [.text(")")])
    return .leaf(id)
  }

  private func joined(_ expr: ExprSyntax) -> Bool {
    if let infix = expr.as(InfixOperatorExprSyntax.self), let op = infix.operator.as(BinaryOperatorExprSyntax.self)?.operator.text { return op == "&&" || op == "||" }
    return expr.as(AwaitExprSyntax.self).map { joined($0.expression) } ?? expr.as(TupleExprSyntax.self).map { $0.elements.count == 1 } ?? false
  }

  @discardableResult
  private func decision(_ expr: ExprSyntax) -> Logic {
    let found = logic(expr)
    if found.leaves > 0 { record("D", expr.range, found.text) }
    return found
  }

  /// The conditions of an `if`, `guard` or `while`: all must hold, in order.
  private func conditions(_ list: ConditionElementListSyntax) -> Logic? {
    var all: Logic? = nil
    for element in list {
      var one = Logic.unknown
      switch element.condition {
      case .expression(let expr): one = logic(expr)
      case .optionalBinding(let binding):
        if let value = binding.initializer?.value {
          if let group = edits.group("o:\(value.start):\(value.stop)") {
            let id = slot(2)
            edits.wrap(value.range, group, [.text("__sc_o("), .id(id), .text(", ")], [.text(")")])
            one = .leaf(id)
          }
        } else if let name = binding.pattern.as(IdentifierPatternSyntax.self)?.identifier, let group = edits.group("o:\(name.start):\(name.stop)") {
          let id = slot(2)
          let at = binding.typeAnnotation?.stop ?? name.stop
          edits.after(at, [.begin(group), .text(" = __sc_o("), .id(id), .text(", \(name.text))"), .end(group)])
          one = .leaf(id)
        }
      case .matchingPattern, .availability: break
      }
      if let slots = one.entry, element.id != list.first?.id { record("R", element.range, self.list(slots)) }
      all = all.map { .and($0, one) } ?? one
    }
    if let all, all.leaves > 0 { record("D", list.range, all.text) }
    return all
  }

  override func visit(_ node: IfExprSyntax) -> SyntaxVisitorContinueKind {
    let all = conditions(node.conditions)
    if node.elseBody == nil {
      if let slots = all?.exits(false) {
        record("B", node.range, "no-else \(list(slots))")
      } else if !Body.around(node).mayBuild, let group = edits.group("i:\(node.stop)") {
        let id = slot()
        edits.after(node.stop, [.begin(group), .text(" else { let _ = __sc_h("), .id(id), .text(") }"), .end(group)])
        record("B", node.range, "no-else \(id)")
      } else {
        record("B", node.range, "no-else ?")
      }
    }
    return .visitChildren
  }
  override func visit(_ node: GuardStmtSyntax) -> SyntaxVisitorContinueKind {
    let all = conditions(node.conditions)
    record("B", node.range, "guard-pass \(all?.exits(true).map(list) ?? "?")")
    return .visitChildren
  }
  override func visit(_ node: WhileStmtSyntax) -> SyntaxVisitorContinueKind {
    let all = conditions(node.conditions)
    record("B", node.range, "while-end \(all?.exits(false).map(list) ?? "?")")
    return .visitChildren
  }
  override func visit(_ node: RepeatStmtSyntax) -> SyntaxVisitorContinueKind { decision(node.condition); return .visitChildren }
  override func visit(_ node: WhereClauseSyntax) -> SyntaxVisitorContinueKind { decision(node.condition); return .visitChildren }
  override func visit(_ node: TernaryExprSyntax) -> SyntaxVisitorContinueKind {
    guard inBody(node) else { return .visitChildren }
    let found = decision(node.condition)
    for (side, value) in [(node.thenExpression, true), (node.elseExpression, false)] {
      let slots = found.exits(value).map(list) ?? "?"
      record("R", side.range, slots)
      record("B", side.range, "\(value ? "then" : "else") \(slots)")
    }
    return .visitChildren
  }
  override func visit(_ node: InfixOperatorExprSyntax) -> SyntaxVisitorContinueKind {
    guard let op = node.operator.as(BinaryOperatorExprSyntax.self)?.operator.text, inBody(node) else { return .visitChildren }
    if op == "&&" || op == "||", !decided.contains(node.id) { decision(ExprSyntax(node)) }
    if op == "??", let group = edits.group("n:\(node.rightOperand.start)") {
      let id = slot()
      edits.wrap(node.rightOperand.range, group, [.text("__sc_v(__sc_h("), .id(id), .text("), ")], [.text(")")])
      record("R", node.rightOperand.range, "\(id)")
      record("B", node.rightOperand.range, "nil \(id)")
    }
    return .visitChildren
  }

  /// Default arguments, stored properties and attributes are left alone.
  private func inBody(_ node: some SyntaxProtocol) -> Bool {
    var at = node.parent
    while let here = at {
      if here.is(CodeBlockItemListSyntax.self) { return !topLevel(here.cast(CodeBlockItemListSyntax.self)) }
      if here.is(MemberBlockSyntax.self) || here.is(AttributeSyntax.self) || here.is(FunctionParameterSyntax.self) || here.is(EnumCaseElementSyntax.self) { return false }
      at = here.parent
    }
    return false
  }

  // MARK: What to leave alone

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
  /// The whole body is a group too: an error that no single edit explains takes it out.
  private func body(_ attributes: AttributeListSyntax?, _ block: (some SyntaxProtocol)?) -> SyntaxVisitorContinueKind {
    if let attributes, copied(attributes) { return .skipChildren }
    guard let block else { return .visitChildren }
    guard let group = edits.group("f:\(block.start)") else { return .skipChildren }
    edits.wrap(block.range, group, [], [])
    return .visitChildren
  }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind { body(node.attributes, node.body) }
  override func visit(_ node: InitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(node.attributes, node.body) }
  override func visit(_ node: DeinitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(nil, node.body) }
  override func visit(_ node: AccessorDeclSyntax) -> SyntaxVisitorContinueKind { body(nil, node.body) }
  override func visit(_ node: AccessorBlockSyntax) -> SyntaxVisitorContinueKind {
    if case .getter = node.accessors { return body(nil, node) }
    return .visitChildren
  }
  override func visit(_ node: VariableDeclSyntax) -> SyntaxVisitorContinueKind { copied(node.attributes) ? .skipChildren : .visitChildren }
  override func visit(_ node: SubscriptDeclSyntax) -> SyntaxVisitorContinueKind { copied(node.attributes) ? .skipChildren : .visitChildren }
}

/// Bodies that the compiler copies into other modules at any cost.
func copied(_ attributes: AttributeListSyntax) -> Bool {
  attributes.contains { element in
    guard case .attribute(let attribute) = element else { return false }
    return ["_transparent", "_alwaysEmitIntoClient", "backDeployed", "_semantics"].contains(attribute.attributeName.trimmedDescription)
  }
}
