import SwiftIfConfig
import SwiftSyntax

/// A boolean expression as its conditions.
indirect enum Logic {
  /// A condition, by the slots that say that it was false and those that say that it was true.
  case leaf(no: [Int], yes: [Int])
  case not(Logic)
  case and(Logic, Logic)
  case or(Logic, Logic)
  /// A literal, or a condition that has no probe.
  case unknown

  /// The slots whose hit means the expression came out as `value`. Short
  /// circuits make this exact: each condition's outcome fixes what is next.
  func exits(_ value: Bool) -> [Int]? {
    switch self {
    case .leaf(let no, let yes): return value ? yes : no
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
    case .leaf(let no, let yes): return no + yes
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
    case .leaf(let no, let yes): return no.map(String.init).joined(separator: ",") + "/" + yes.map(String.init).joined(separator: ",")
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
/// `D <span> <logic>` a decision, its conditions as `<false>/<true>`,
/// `N <span> <slots> <name>` a function.
/// `*` stands for every probe inside the span.
final class Coverage: SyntaxVisitor {
  var edits: Edits
  var slots = 0
  var records: [String] = []
  private let lines: Lines
  private let config: any BuildConfiguration
  private var decided: Set<SyntaxIdentifier> = []
  /// What a block's first probe is, by the block, and what says that a `guard` let the code go on.
  private var firsts: [SyntaxIdentifier: [Int]] = [:]
  private var passes: [SyntaxIdentifier: [Int]] = [:]
  /// Records that need the probes of code further down.
  private var later: [() -> Void] = []

  /// A body that finds the running test's bytes once, for all its probes.
  private struct Frame {
    let list: SyntaxIdentifier
    let at: Int
    /// A body that is one value has no place for a variable: its probes look for themselves.
    let direct: Bool
    var used = false
  }
  private var frames: [Frame] = []

  init(lines: Lines, config: any BuildConfiguration, skip: Set<String>) {
    self.lines = lines
    self.config = config
    edits = Edits(skip: skip)
    super.init(viewMode: .sourceAccurate)
  }

  private func slot(_ count: Int = 1) -> Int { defer { slots += count }; return slots }
  private func record(_ kind: String, _ range: Range<Int>, _ rest: String) { records.append("\(kind) \(lines.span(range)) \(rest)") }
  private func list(_ slots: [Int]) -> String { slots.map(String.init).joined(separator: ",") }
  func finish() { for step in later { step() } }

  /// The start of a call of one of the probes.
  private func probe(_ name: String, _ id: Int) -> [Part] {
    guard let frame = frames.last, !frame.direct else { return [.text("__sc_\(name)("), .id(id)] }
    frames[frames.count - 1].used = true
    return [.text("__sc_\(name)r(__sc, "), .id(id)]
  }
  private func hit(_ id: Int) -> [Part] { [.text("let _ = ")] + probe("h", id) + [.text(")")] }

  // MARK: Blocks

  override func visit(_ node: CodeBlockItemListSyntax) -> SyntaxVisitorContinueKind {
    guard let parent = node.parent, !parent.is(SourceFileSyntax.self), !topLevel(node) else { return .visitChildren }
    if let at = opening(parent) {
      let one = node.count == 1 && value(parent)
      frames.append(Frame(list: node.id, at: at, direct: one && !(node.first?.expression?.isBranching == true && Returns.check(node))))
    }
    block(node, owner: parent)
    return .visitChildren
  }

  override func visitPost(_ node: CodeBlockItemListSyntax) {
    guard let frame = frames.last, frame.list == node.id else { return }
    frames.removeLast()
    if frame.used { edits.after(frame.at, [.text(" let __sc = __sc_run();")]) }
  }

  /// Where the body of a function, an accessor or a closure starts.
  private func opening(_ owner: Syntax) -> Int? {
    if let closure = owner.as(ClosureExprSyntax.self) { return closure.signature?.inKeyword.endPositionBeforeTrailingTrivia.utf8Offset ?? closure.leftBrace.endPositionBeforeTrailingTrivia.utf8Offset }
    if let block = owner.as(AccessorBlockSyntax.self) { return block.leftBrace.endPositionBeforeTrailingTrivia.utf8Offset }
    guard let block = owner.as(CodeBlockSyntax.self), let parent = block.parent else { return nil }
    guard parent.is(FunctionDeclSyntax.self) || parent.is(InitializerDeclSyntax.self) || parent.is(DeinitializerDeclSyntax.self) || parent.is(AccessorDeclSyntax.self) else { return nil }
    return block.leftBrace.endPositionBeforeTrailingTrivia.utf8Offset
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
    var passed: SyntaxIdentifier? = nil
    for item in items {
      if case .decl(let decl) = item.item, !decl.is(VariableDeclSyntax.self), !decl.is(IfConfigDeclSyntax.self), !decl.is(MacroExpansionDeclSyntax.self) { continue }
      if case .decl(let decl) = item.item, decl.is(IfConfigDeclSyntax.self) {
        if first == nil { first = "*" }
        if Leaves.check(item) { current = nil }
        continue
      }
      let key = "s:\(item.start)"
      if current == nil {
        if single, let expr = item.expression, !expr.isAssignment, !expr.isNever, !expr.isDelegation, !(expr.isBranching && Returns.check(items)) {
          if expr.isBranching {
            first = "*"
            record("S", item.item.range, "*")
            continue
          }
          if returns(owner, expr), let group = edits.group(key) {
            let id = slot()
            edits.before(item.start, [.begin(group)] + hit(id) + [.text("; return "), .end(group)])
            current = [id]
          } else if !expr.is(ClosureExprSyntax.self), let group = edits.group("S:\(item.start)") {
            let id = slot()
            edits.wrap(expr.range, group, [.text("__sc_v(")] + probe("h", id) + [.text("), ")], [.text(")")])
            current = [id]
          }
        } else if let group = edits.group(key) {
          let id = slot()
          edits.before(item.start, [.begin(group)] + hit(id) + [.text("; "), .end(group)])
          current = [id]
        }
      }
      let slots = current.map(list) ?? "?"
      if first == nil {
        first = slots
        if let current { firsts[owner.id] = current }
      }
      if let guarded = passed, let current { passes[guarded] = current }
      passed = nil
      record("S", item.item.range, slots)
      if let loop = item.item.as(WhileStmtSyntax.self) { passes[Syntax(loop).id] = current }
      if Leaves.check(item) { current = nil }
      if let guarded = item.item.as(GuardStmtSyntax.self) {
        // What follows says that the condition held.
        current = nil
        passed = Syntax(guarded).id
      }
    }
    if let guarded = passed, let last = items.last(where: { $0.item.is(GuardStmtSyntax.self) }), let group = edits.group("p:\(last.stop)") {
      let id = slot()
      edits.after(last.stop, [.begin(group), .text("; ")] + hit(id) + [.end(group)])
      passes[guarded] = [id]
    }
    entry(owner, items, first)
  }

  /// Whether a block's only expression may be its value.
  private func value(_ owner: Syntax) -> Bool {
    if owner.is(ClosureExprSyntax.self) || owner.is(AccessorBlockSyntax.self) { return true }
    if owner.is(SwitchCaseSyntax.self) { return owner.parent?.parent?.as(SwitchExprSyntax.self).map { ExprSyntax($0).isGiven } ?? true }
    if owner.is(IfConfigClauseSyntax.self) { return true }
    guard let block = owner.as(CodeBlockSyntax.self), let parent = block.parent else { return false }
    if let branch = parent.as(IfExprSyntax.self) { return ExprSyntax(branch).isGiven }
    if let accessor = parent.as(AccessorDeclSyntax.self) { return accessor.accessorSpecifier.text == "get" }
    if let function = parent.as(FunctionDeclSyntax.self) {
      let type = function.signature.returnClause?.type.trimmedDescription
      return type != nil && type != "Void" && type != "()"
    }
    return false
  }

  /// Whether a block's value can be given with `return`. In a closure that would change how its type
  /// is found, and `some` results may come from a result builder, which a `return` turns off.
  private func returns(_ owner: Syntax, _ value: ExprSyntax) -> Bool {
    if owner.is(ClosureExprSyntax.self) { return value.is(ClosureExprSyntax.self) }
    if let accessor = owner.as(AccessorBlockSyntax.self) { return !opaque(Syntax(accessor)) }
    if let function = owner.parent?.as(FunctionDeclSyntax.self) { return function.signature.returnClause.map { !$0.type.is(SomeOrAnyTypeSyntax.self) } ?? false && !builds(function.attributes) }
    if let accessor = owner.parent?.as(AccessorDeclSyntax.self) { return !opaque(Syntax(accessor)) }
    return false
  }
  /// Whether one of the attributes may name a result builder: those are types.
  private func builds(_ attributes: AttributeListSyntax) -> Bool {
    attributes.contains { $0.as(AttributeSyntax.self).map { ($0.attributeName.trimmedDescription.first?.isUppercase ?? false) && $0.attributeName.trimmedDescription != "MainActor" } ?? true }
  }
  private func opaque(_ node: Syntax) -> Bool {
    var at = node.parent
    while let here = at {
      if let binding = here.as(PatternBindingSyntax.self) { return binding.typeAnnotation?.type.is(SomeOrAnyTypeSyntax.self) ?? false }
      if here.is(SubscriptDeclSyntax.self) || here.is(MemberBlockSyntax.self) { return false }
      at = here.parent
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
        edits.before(close.start, [.begin(group)] + hit(id) + [.text("; "), .end(group)])
        slots = "\(id)"
        firsts[owner.id] = [id]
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
    edits.wrap(expr.range, group, probe("c", id) + [.text(", ")], [.text(")")])
    return .leaf(no: [id], yes: [id + 1])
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
        if let name = binding.pattern.as(IdentifierPatternSyntax.self), name.identifier.text == "self", ["self", nil].contains(binding.initializer?.value.trimmedDescription) {
          // `let self` in this exact form is what allows members without `self.` after it.
          if let group = edits.group("o:\(name.start):\(name.stop)") {
            let id = slot(2)
            edits.before(element.start, [.begin(group)] + probe("c", id) + [.text(", self != nil), "), .end(group)])
            one = .leaf(no: [id], yes: [id + 1])
          }
        } else if let value = binding.initializer?.value {
          if let group = edits.group("o:\(value.start):\(value.stop)") {
            let id = slot(2)
            edits.wrap(value.range, group, probe("o", id) + [.text(", ")], [.text(")")])
            one = .leaf(no: [id], yes: [id + 1])
          }
        } else if let name = binding.pattern.as(IdentifierPatternSyntax.self)?.identifier, let group = edits.group("o:\(name.start):\(name.stop)") {
          let id = slot(2)
          let at = binding.typeAnnotation?.stop ?? name.stop
          edits.after(at, [.begin(group), .text(" = ")] + probe("o", id) + [.text(", \(name.text))"), .end(group)])
          one = .leaf(no: [id], yes: [id + 1])
        }
      case .matchingPattern, .availability: break
      }
      if let slots = one.entry, element.id != list.first?.id { record("R", element.range, self.list(slots)) }
      all = all.map { .and($0, one) } ?? one
    }
    if let all, all.leaves > 0 { record("D", list.range, all.text) }
    return all
  }

  /// The only condition of a statement, if the code on its two sides can say how it came out, and
  /// whether it is turned around by a `!`.
  private func alone(_ list: ConditionElementListSyntax) -> (counts: Bool, turned: Bool)? {
    guard list.count == 1, let only = list.first else { return nil }
    switch only.condition {
    case .optionalBinding: return (true, false)
    case .matchingPattern, .availability: return (false, false)
    case .expression(var expr):
      var turned = false
      while true {
        if joined(expr) || expr.is(BooleanLiteralExprSyntax.self) { return nil }
        decided.insert(expr.id)
        if let tuple = expr.as(TupleExprSyntax.self), tuple.elements.count == 1, let inner = tuple.elements.first, inner.label == nil { expr = inner.expression }
        else if let prefix = expr.as(PrefixOperatorExprSyntax.self), prefix.operator.text == "!" { expr = prefix.expression; turned.toggle() }
        else { return (true, turned) }
      }
    }
  }

  /// Records a lone condition once the probes on its two sides are known.
  private func sided(_ list: ConditionElementListSyntax, _ alone: (counts: Bool, turned: Bool), no: [Int]?, yes: [Int]?) {
    guard alone.counts, let no, let yes else { return }
    record("D", list.range, Logic.leaf(no: alone.turned ? yes : no, yes: alone.turned ? no : yes).text)
  }

  /// What says that an `if` was looked at: either side was.
  private func sides(_ node: IfExprSyntax) -> [Int]? {
    guard let yes = firsts[Syntax(node.body).id], let no = otherwise(node) else { return nil }
    return yes + no
  }
  private func otherwise(_ node: IfExprSyntax) -> [Int]? {
    switch node.elseBody {
    case .codeBlock(let block): return firsts[Syntax(block).id]
    case .ifExpr(let next): return sides(next) ?? looked[next.id]
    case nil: return firsts[Syntax(node).id]
    }
  }
  /// The slots of the conditions of an `if` that has them.
  private var looked: [SyntaxIdentifier: [Int]] = [:]

  override func visit(_ node: IfExprSyntax) -> SyntaxVisitorContinueKind {
    if let one = alone(node.conditions) {
      if node.elseBody == nil, !Body.around(node).mayBuild, let group = edits.group("i:\(node.stop)") {
        let id = slot()
        edits.after(node.stop, [.begin(group), .text(" else { ")] + hit(id) + [.text(" }"), .end(group)])
        firsts[Syntax(node).id] = [id]
      }
      if node.elseBody != nil || firsts[Syntax(node).id] != nil {
        later.append { [unowned self] in
          let no = otherwise(node)
          if node.elseBody == nil { record("B", node.range, "no-else \(no.map(list) ?? "?")") }
          sided(node.conditions, one, no: no, yes: firsts[Syntax(node.body).id])
        }
        return .visitChildren
      }
    }
    let all = conditions(node.conditions)
    looked[node.id] = all?.entry
    if node.elseBody == nil {
      if let slots = all?.exits(false) {
        record("B", node.range, "no-else \(list(slots))")
      } else if !Body.around(node).mayBuild, let group = edits.group("i:\(node.stop)") {
        let id = slot()
        edits.after(node.stop, [.begin(group), .text(" else { ")] + hit(id) + [.text(" }"), .end(group)])
        record("B", node.range, "no-else \(id)")
      } else {
        record("B", node.range, "no-else ?")
      }
    }
    return .visitChildren
  }
  override func visit(_ node: GuardStmtSyntax) -> SyntaxVisitorContinueKind {
    guard let one = alone(node.conditions) else {
      let all = conditions(node.conditions)
      record("B", node.range, "guard-pass \(all?.exits(true).map(list) ?? "?")")
      return .visitChildren
    }
    later.append { [unowned self] in
      let yes = passes[Syntax(node).id]
      record("B", node.range, "guard-pass \(yes.map(list) ?? "?")")
      sided(node.conditions, one, no: firsts[Syntax(node.body).id], yes: yes)
    }
    return .visitChildren
  }
  override func visit(_ node: WhileStmtSyntax) -> SyntaxVisitorContinueKind {
    // A loop whose body never leaves it ends only when its condition fails.
    guard !Leaves.check(node), let one = alone(node.conditions) else {
      let all = conditions(node.conditions)
      record("B", node.range, "while-end \(all?.exits(false).map(list) ?? "?")")
      return .visitChildren
    }
    later.append { [unowned self] in
      let no = passes[Syntax(node).id]
      record("B", node.range, "while-end \(no.map(list) ?? "?")")
      sided(node.conditions, one, no: no, yes: firsts[Syntax(node.body).id])
    }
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
      edits.wrap(node.rightOperand.range, group, [.text("__sc_v(")] + probe("h", id) + [.text("), ")], [.text(")")])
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
