import SwiftSyntax

/// A piece of inserted text. Probe numbers are known only when every file has
/// been read, and `begin`/`end` mark a group's place in the written file, so
/// that a compiler error there can be traced back to it.
enum Part {
  case text(String)
  /// A probe's number, or that of the first of several.
  case id(Int, Int)
  case begin(Int)
  case end(Int)
  /// The start of a probe's call; how it finds the test's bytes is known at the end of the body.
  case probe(String, Lookup)
  /// The whole call that marks code as reached.
  case hit(Int, Lookup?)
}

/// How the probes of one body find the running test's bytes: a body with one probe has it look for itself.
final class Lookup {
  var direct: Bool
  var probes = 0
  init(direct: Bool) { self.direct = direct }
  var shared: Bool { !direct && probes > 1 }
}

struct Edit {
  let offset: Int
  let closer: Bool
  let order: Int
  let parts: [Part]
}

/// Insertions into one file. Nothing of the file is ever removed or replaced.
struct Edits {
  private(set) var all: [Edit] = []
  private(set) var groups: [String] = []
  let skip: Set<String>

  init(skip: Set<String>) { self.skip = skip }

  /// A new group, or nothing when an earlier build rejected it.
  mutating func group(_ key: String) -> Int? {
    if skip.contains(key) { return nil }
    groups.append(key)
    return groups.count - 1
  }

  mutating func before(_ offset: Int, _ parts: [Part]) {
    all.append(Edit(offset: offset, closer: false, order: all.count, parts: parts))
  }

  mutating func after(_ offset: Int, _ parts: [Part]) {
    all.append(Edit(offset: offset, closer: true, order: all.count, parts: parts))
  }

  /// Takes out the statements that mark these numbers as reached.
  mutating func drop(_ ids: Set<Int>) {
    if ids.isEmpty { return }
    all.removeAll { edit in edit.parts.contains { if case .hit(let id, _) = $0 { ids.contains(id) } else { false } } }
  }

  /// The probes that stand between two places.
  func probes(in range: Range<Int>) -> [Int] {
    all.filter { range.contains($0.offset) || $0.offset == range.upperBound && $0.closer }.flatMap(\.parts).flatMap { part -> [Int] in
      switch part {
      case .id(let id, let count): return Array(id..<id + count)
      case .hit(let id, _): return [id]
      default: return []
      }
    }
  }

  mutating func wrap(_ range: Range<Int>, _ group: Int, _ open: [Part], _ close: [Part]) {
    before(range.lowerBound, [.begin(group)] + open)
    after(range.upperBound, close + [.end(group)])
  }

  /// The file with every edit in place, and where each group ended up.
  func render(_ source: [UInt8], base: Int) -> (text: [UInt8], places: [(Int, Int)]) {
    // What ends at an offset comes before what starts there: inner ends first, outer starts first.
    let sorted = all.sorted {
      if $0.offset != $1.offset { return $0.offset < $1.offset }
      if $0.closer != $1.closer { return $0.closer }
      return $0.closer ? $0.order > $1.order : $0.order < $1.order
    }
    var out: [UInt8] = []
    out.reserveCapacity(source.count * 2)
    var places = [(Int, Int)](repeating: (-1, -1), count: groups.count)
    var at = 0
    for edit in sorted {
      out.append(contentsOf: source[at..<edit.offset])
      at = edit.offset
      for part in edit.parts {
        switch part {
        case .text(let text): out.append(contentsOf: text.utf8)
        case .id(let id, _): out.append(contentsOf: String(base + id).utf8)
        // A group in several places is between the first and the last.
        case .begin(let group): if places[group].0 < 0 { places[group].0 = out.count }
        case .end(let group): places[group].1 = out.count
        case .hit(let id, let lookup): out.append(contentsOf: (lookup?.shared == true ? "__sc.h(\(base + id))" : "__sc_h\(base + id)()").utf8)
        case .probe(let name, let lookup): out.append(contentsOf: (lookup.shared ? "__sc.\(name)(" : "__sc_\(name)(").utf8)
        }
      }
    }
    out.append(contentsOf: source[at...])
    return (out, places)
  }
}

extension SyntaxProtocol {
  var start: Int { positionAfterSkippingLeadingTrivia.utf8Offset }
  var stop: Int { endPositionBeforeTrailingTrivia.utf8Offset }
  var range: Range<Int> { start..<max(start, stop) }
}

/// An `if` or `switch` in statement position is wrapped in a statement node.
extension CodeBlockItemSyntax {
  var expression: ExprSyntax? {
    switch item {
    case .expr(let expr): return expr
    case .stmt(let stmt): return stmt.as(ExpressionStmtSyntax.self)?.expression
    case .decl: return nil
    }
  }
}

extension ExprSyntax {
  var isAssignment: Bool {
    guard let infix = self.as(InfixOperatorExprSyntax.self) else { return self.as(TryExprSyntax.self)?.expression.isAssignment ?? self.as(AwaitExprSyntax.self)?.expression.isAssignment ?? false }
    if infix.operator.is(AssignmentExprSyntax.self) { return true }
    guard let op = infix.operator.as(BinaryOperatorExprSyntax.self)?.operator.text else { return false }
    return op.hasSuffix("=") && !["==", "!=", "<=", ">=", "===", "!==", "~="].contains(op)
  }
  /// Calls that never return: a wrapper would hide that from the compiler.
  var isNever: Bool {
    guard let name = self.as(FunctionCallExprSyntax.self)?.name else { return false }
    return project.never.contains(name)
  }
  /// `self.init(…)` and `super.init(…)` must be statements of their own.
  var isDelegation: Bool {
    if let inner = self.as(TryExprSyntax.self) { return inner.expression.isDelegation }
    if let inner = self.as(AwaitExprSyntax.self) { return inner.expression.isDelegation }
    if let inner = self.as(ForceUnwrapExprSyntax.self) { return inner.expression.isDelegation }
    guard let member = self.as(FunctionCallExprSyntax.self)?.calledExpression.as(MemberAccessExprSyntax.self), member.declName.baseName.text == "init" else { return false }
    guard ["self", "super"].contains(member.base?.trimmedDescription ?? "") else { return false }
    // In a static method or getter `self.init(…)` is a value like any other.
    var around = parent
    while let node = around, !node.is(MemberBlockSyntax.self) {
      if node.is(InitializerDeclSyntax.self) { return true }
      if node.is(FunctionDeclSyntax.self) || node.is(AccessorBlockSyntax.self) || node.is(ClosureExprSyntax.self) { return false }
      around = node.parent
    }
    return true
  }
  var isBranching: Bool { self.is(IfExprSyntax.self) || self.is(SwitchExprSyntax.self) }
}

extension ExprSyntax {
  /// Whether an `if` or `switch` is the value of what is around it, so that its branches are values too.
  var isGiven: Bool {
    let place = parent?.as(ExpressionStmtSyntax.self)?.parent ?? parent
    guard let list = place?.as(CodeBlockItemSyntax.self)?.parent?.as(CodeBlockItemListSyntax.self) else { return true }
    guard list.count == 1, let owner = list.parent else { return false }
    let holder = owner.is(CodeBlockSyntax.self) ? owner.parent ?? owner : owner
    if let function = holder.as(FunctionDeclSyntax.self) { return !["Void", "()", nil].contains(function.signature.returnClause?.type.trimmedDescription) && !Returns.check(list) }
    if let accessor = holder.as(AccessorDeclSyntax.self) { return accessor.accessorSpecifier.text == "get" && !Returns.check(list) }
    if holder.is(AccessorBlockSyntax.self) || holder.is(ClosureExprSyntax.self) { return !Returns.check(list) }
    if holder.is(IfConfigClauseSyntax.self) { return true }
    if let branch = holder.as(IfExprSyntax.self) { return ExprSyntax(branch).isGiven }
    if holder.is(SwitchCaseSyntax.self), let choice = holder.parent?.parent?.as(SwitchExprSyntax.self) { return ExprSyntax(choice).isGiven }
    return false
  }
}

/// Whether running a statement can end anywhere but after it.
final class Leaves: SyntaxVisitor {
  private var found = false
  static func check(_ node: some SyntaxProtocol) -> Bool {
    let finder = Leaves(viewMode: .sourceAccurate)
    finder.walk(node)
    return finder.found
  }
  private func hit() -> SyntaxVisitorContinueKind { found = true; return .skipChildren }
  override func visit(_ node: ReturnStmtSyntax) -> SyntaxVisitorContinueKind { hit() }
  override func visit(_ node: ThrowStmtSyntax) -> SyntaxVisitorContinueKind { hit() }
  override func visit(_ node: BreakStmtSyntax) -> SyntaxVisitorContinueKind { hit() }
  override func visit(_ node: ContinueStmtSyntax) -> SyntaxVisitorContinueKind { hit() }
  override func visit(_ node: FallThroughStmtSyntax) -> SyntaxVisitorContinueKind { hit() }
  override func visit(_ node: ForStmtSyntax) -> SyntaxVisitorContinueKind { node.tryKeyword != nil ? hit() : .visitChildren }
  override func visit(_ node: TryExprSyntax) -> SyntaxVisitorContinueKind { node.questionOrExclamationMark == nil ? hit() : .visitChildren }
  override func visit(_ node: ClosureExprSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: ClassDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: StructDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: EnumDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
}

/// Whether a loop's body has a `break` that may end the loop. One of a loop or `switch` inside counts too: better one too many.
final class Breaks: SyntaxVisitor {
  private var found = false
  static func check(_ node: some SyntaxProtocol) -> Bool {
    let finder = Breaks(viewMode: .sourceAccurate)
    finder.walk(node)
    return finder.found
  }
  override func visit(_ node: BreakStmtSyntax) -> SyntaxVisitorContinueKind { found = true; return .skipChildren }
  override func visit(_ node: ClosureExprSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
}

/// Whether a body has a `return` of its own, which rules a result builder out.
final class Returns: SyntaxVisitor {
  private var found = false
  static func check(_ node: some SyntaxProtocol) -> Bool {
    let finder = Returns(viewMode: .sourceAccurate)
    finder.walk(node)
    return finder.found
  }
  override func visit(_ node: ReturnStmtSyntax) -> SyntaxVisitorContinueKind { found = true; return .skipChildren }
  override func visit(_ node: ClosureExprSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: ClassDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: StructDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  override func visit(_ node: EnumDeclSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
}

/// The body around a statement: a function, a getter or a closure.
enum Body {
  case function(returns: Bool, attributes: AttributeListSyntax?, CodeBlockItemListSyntax)
  case getter(attributes: AttributeListSyntax?, CodeBlockItemListSyntax)
  case closure(CodeBlockItemListSyntax)
  case none

  static func around(_ node: some SyntaxProtocol) -> Body {
    var at = node.parent
    while let here = at {
      if let closure = here.as(ClosureExprSyntax.self) { return .closure(closure.statements) }
      if let function = here.as(FunctionDeclSyntax.self) {
        guard let body = function.body else { return .none }
        let type = function.signature.returnClause?.type.trimmedDescription
        return .function(returns: type != nil && type != "Void" && type != "()", attributes: function.attributes, body.statements)
      }
      if let initializer = here.as(InitializerDeclSyntax.self), let body = initializer.body { return .function(returns: false, attributes: nil, body.statements) }
      if let deinitializer = here.as(DeinitializerDeclSyntax.self), let body = deinitializer.body { return .function(returns: false, attributes: nil, body.statements) }
      if let accessor = here.as(AccessorDeclSyntax.self), let body = accessor.body {
        if accessor.accessorSpecifier.text == "get" { return .getter(attributes: attributes(of: accessor), body.statements) }
        return .function(returns: false, attributes: nil, body.statements)
      }
      if let block = here.as(AccessorBlockSyntax.self), case .getter(let items) = block.accessors { return .getter(attributes: attributes(of: block), items) }
      at = here.parent
    }
    return .none
  }

  private static func attributes(of node: some SyntaxProtocol) -> AttributeListSyntax? {
    var at = node.parent
    while let here = at {
      if let variable = here.as(VariableDeclSyntax.self) { return variable.attributes }
      if let subscripting = here.as(SubscriptDeclSyntax.self) { return subscripting.attributes }
      at = here.parent
    }
    return nil
  }

  /// Whether a result builder could take a call in this body for content. A `return` rules that out.
  var takesContent: Bool {
    switch self {
    case .none: return false
    case .function(let returns, _, let items): return returns && !Returns.check(items)
    case .getter(_, let items), .closure(let items): return !Returns.check(items)
    }
  }

  /// Whether a result builder may turn this body's statements into a value.
  /// Nothing in the file says so for a closure: only its shape can rule it out.
  var mayBuild: Bool {
    switch self {
    case .none: return false
    case .function(let returns, _, let items): return returns && items.count > 1 && !Returns.check(items)
    case .getter(_, let items): return items.count > 1 && !Returns.check(items)
    case .closure(let items): return !Returns.check(items)
    }
  }
  /// The same for a loop. A closure that builds something is given to a type,
  /// as in `List { for … }`; where another takes one, the compiler says so.
  static func mayBuildLoop(at node: some SyntaxProtocol) -> Bool {
    let body = Body.around(node)
    guard case .closure = body, body.mayBuild else { return body.mayBuild }
    var at = node.parent
    while let here = at, !here.is(ClosureExprSyntax.self) { at = here.parent }
    while let here = at, !here.is(CodeBlockItemSyntax.self) {
      if let call = here.as(FunctionCallExprSyntax.self) {
        let name = call.calledExpression.as(MemberAccessExprSyntax.self)?.declName.baseName.text ?? call.calledExpression.trimmedDescription
        return name.first?.isUppercase ?? true && !["Array", "AsyncStream", "AsyncThrowingStream", "String", "Task", "Thread"].contains(String(name.prefix { $0 != "<" }))
      }
      at = here.parent
    }
    return false
  }
}

extension DeclSyntax {
  /// `@available(*, unavailable)`: nothing may call it, and the compiler makes no code for it.
  var isUnavailable: Bool {
    guard let list = asProtocol((any WithAttributesSyntax).self)?.attributes, !list.isEmpty else { return false }
    for case .attribute(let attribute) in list where attribute.attributeName.trimmedDescription == "available" {
      // `@`, `available`, `(`, `*`, `,`, `unavailable`
      if attribute.tokens(viewMode: .sourceAccurate).prefix(6).map(\.text).suffix(3) == ["*", ",", "unavailable"] { return true }
    }
    return false
  }
}
