import SwiftIfConfig
import SwiftSyntax

/// What says that something happened: any of these probes, or any probe inside of it.
enum By {
  case probes([Int])
  case inside
}

/// One condition: where it is, how its probe is written, and what says how it came out.
final class Leaf {
  enum Form {
    case value
    /// An optional binding's value.
    case optional
    /// `let self`, in the form that allows members without `self.` after it.
    case itself(before: Int)
    /// `let name`, whose value is the name's own.
    case short(String, at: Int)
  }
  let range: Range<Int>
  /// The condition as it is written, with the name it gives its value.
  let shown: Range<Int>
  let form: Form
  var no: [Int]? = nil
  var yes: [Int]? = nil
  init(_ range: Range<Int>, _ form: Form, shown: Range<Int>? = nil) { self.range = range; self.form = form; self.shown = shown ?? range }
}

/// A boolean expression as its conditions.
indirect enum Logic {
  case leaf(Leaf)
  case not(Logic)
  case and(Logic, Logic)
  case or(Logic, Logic)
  case literal(Bool)
  /// What no probe can follow: a pattern, or a check of the system's version.
  case unknown

  /// One way through: how it came out, what each condition on the way was, and whether the last of them says so.
  struct Way {
    var outcome: Bool
    var steps: [(leaf: Leaf, value: Bool)] = []
    var told = true
  }

  /// How many ways there are to each outcome.
  var count: (yes: Int, no: Int) {
    func times(_ a: Int, _ b: Int) -> Int { min(a * b, 1 << 20) }
    switch self {
    case .leaf, .unknown: return (1, 1)
    case .literal(let value): return value ? (1, 0) : (0, 1)
    case .not(let inner): let ways = inner.count; return (ways.no, ways.yes)
    case .and(let left, let right): let (a, b) = (left.count, right.count); return (times(a.yes, b.yes), a.no + times(a.yes, b.no))
    case .or(let left, let right): let (a, b) = (left.count, right.count); return (a.yes + times(a.no, b.yes), times(a.no, b.no))
    }
  }

  var ways: [Way] {
    switch self {
    case .leaf(let leaf): return [true, false].map { Way(outcome: $0, steps: [(leaf, $0)]) }
    case .unknown: return [true, false].map { Way(outcome: $0, told: false) }
    case .literal(let value): return [Way(outcome: value)]
    case .not(let inner): return inner.ways.map { Way(outcome: !$0.outcome, steps: $0.steps, told: $0.told) }
    case .and(let left, let right): return joined(left, right, goesOn: true)
    case .or(let left, let right): return joined(left, right, goesOn: false)
    }
  }
  private func joined(_ left: Logic, _ right: Logic, goesOn: Bool) -> [Way] {
    let rest = right.ways
    return left.ways.flatMap { first in
      first.outcome != goesOn ? [first] : rest.map { Way(outcome: $0.outcome, steps: first.steps + $0.steps, told: $0.steps.isEmpty ? first.told && $0.told : $0.told) }
    }
  }

  /// The probes whose hit means the expression came out as `value`: each condition's outcome fixes what is next.
  func exits(_ value: Bool) -> [Int]? {
    switch self {
    case .leaf(let leaf): return value ? leaf.yes : leaf.no
    case .not(let inner): return inner.exits(!value)
    case .and(let left, let right): return value ? right.exits(true) : both(left.exits(false), right.exits(false))
    case .or(let left, let right): return value ? both(left.exits(true), right.exits(true)) : right.exits(false)
    case .literal, .unknown: return nil
    }
  }
  private func both(_ a: [Int]?, _ b: [Int]?) -> [Int]? { a.flatMap { a in b.map { a + $0 } } }

  /// The probes whose hit means the expression was looked at at all.
  var entry: [Int]? {
    switch self {
    case .leaf(let leaf): return leaf.no.flatMap { no in leaf.yes.map { no + $0 } }
    case .not(let inner): return inner.entry
    case .and(let left, _), .or(let left, _): return left.entry
    case .literal, .unknown: return nil
    }
  }

  var leaves: [Leaf] {
    switch self {
    case .leaf(let leaf): return [leaf]
    case .not(let inner): return inner.leaves
    case .and(let left, let right), .or(let left, let right): return left.leaves + right.leaves
    case .literal, .unknown: return []
    }
  }
}

/// What a file has that tests can reach, and which probes say that they did. Places are bytes, probes are counted from
/// the file's own first.
struct Records: Encodable {
  struct Function: Encodable { let start, end: Int; let name: String; var by: [Int] }
  struct Statement: Encodable { let start, end: Int; var by: [Int] }
  struct Arm: Encodable { let key, label: String; var by: [Int] }
  struct Branch: Encodable { let kind: String; let start, end: Int; var arms: [Arm] }
  struct End: Encodable { var by: [Int]; let outcome: Bool; let values: [Int] }
  /// The conditions with every way through them, or none where not every way can be told from another.
  struct Decision: Encodable { let kind: String; let start, end: Int; let conditions: [[Int]]; var ends: [End]; var yes, no: [Int] }
  struct Limit: Encodable { let kind: String; let start, end: Int; let reason: String }
  var functions: [Function] = []
  var statements: [Statement] = []
  var branches: [Branch] = []
  var decisions: [Decision] = []
  var limits: [Limit] = []

  mutating func renumber(_ really: (Int) -> [Int]) {
    func all(_ by: [Int]) -> [Int] { by.flatMap(really) }
    for at in functions.indices { functions[at].by = all(functions[at].by) }
    for at in statements.indices { statements[at].by = all(statements[at].by) }
    for at in branches.indices { for arm in branches[at].arms.indices { branches[at].arms[arm].by = all(branches[at].arms[arm].by) } }
    for at in decisions.indices {
      decisions[at].yes = all(decisions[at].yes)
      decisions[at].no = all(decisions[at].no)
      for end in decisions[at].ends.indices { decisions[at].ends[end].by = all(decisions[at].ends[end].by) }
    }
  }
}

/// Puts coverage probes into one file, on the lines that are there.
final class Coverage: SyntaxVisitor {
  var edits: Edits
  var slots = 0
  private(set) var records = Records()
  private let config: any BuildConfiguration
  private var decided: Set<SyntaxIdentifier> = []
  /// What a block's first probe is, by the block, and what says that a `guard` let the code go on or a loop ended.
  private var firsts: [SyntaxIdentifier: [Int]] = [:]
  private var passes: [SyntaxIdentifier: [Int]] = [:]
  /// What says that a block was entered, where that is not one probe of its own.
  private var entries: [SyntaxIdentifier: By] = [:]
  /// Records that need the probes of code further down.
  private var later: [() -> Void] = []

  /// A body that finds the running test's bytes once, for all its probes.
  private struct Frame {
    let list: SyntaxIdentifier
    let at: Int
    let lookup: Lookup
    /// Whether a result builder may take each statement for content, so that a probe has to be a declaration.
    let content: Bool
  }
  private var frames: [Frame] = [], bodies: [Frame] = []

  /// Probes that are statements of their own, and those of them that others may answer for: code behind
  /// several conditions, and code after an `if` or a loop that can be left.
  private var placed: [Int: Lookup?] = [:]
  private var spare: [(id: Int, instead: () -> [Int]?)] = []
  /// What says that a block ran to its end, that a statement's conditions held, and that they did not.
  private var ends: [SyntaxIdentifier: () -> [Int]?] = [:]
  private var held: [SyntaxIdentifier: [Int]] = [:]
  private var failed: [SyntaxIdentifier: [Int]] = [:]

  /// Whether the file works with values that cannot be copied.
  private let moves: Bool
  /// Whether statements outside of any body run: only in a `main.swift`.
  private let script: Bool
  /// Whether to say how decisions came out, and not only what ran.
  private let branches: Bool

  init(config: any BuildConfiguration, skip: Set<String>, moves: Bool, script: Bool, branches: Bool) {
    self.moves = moves
    self.script = script
    self.branches = branches
    self.config = config
    edits = Edits(skip: skip)
    super.init(viewMode: .sourceAccurate)
  }

  private func slot(_ count: Int = 1) -> Int { defer { slots += count }; return slots }
  /// Whether a public function may hand a probe to another module.
  private(set) var shown = false

  func finish() {
    for step in later { step() }
    var gone: [Int: [Int]] = [:]
    for one in spare {
      guard let lookup = placed[one.id], gone[one.id] == nil, let slots = one.instead(), !slots.isEmpty else { continue }
      gone[one.id] = slots
      lookup?.probes -= 1
    }
    edits.drop(Set(gone.keys))
    for body in bodies where body.lookup.shared { edits.after(body.at, [.text(" let __sc = __sc_run();")]) }
    func really(_ id: Int) -> [Int] { gone[id].map { $0.flatMap(really) } ?? [id] }
    if !gone.isEmpty { records.renumber(really) }
  }
  /// The first probe of a block, if the slots say the same.
  private func instead(of block: some SyntaxProtocol, _ slots: [Int]?) {
    if let first = firsts[Syntax(block).id], first.count == 1, let slots { spare.append((first[0], { slots })) }
  }

  // MARK: Records

  private static let refused = "no probe can stand here without changing what the compiler makes of the code around it"
  private func limit(_ kind: String, _ range: Range<Int>, _ reason: String) {
    records.limits.append(.init(kind: kind, start: range.lowerBound, end: range.upperBound, reason: reason))
  }
  /// The probes that say that something in `range` happened. Without one that is a limit, except where `#if` left nothing to run.
  private func known(_ by: By?, _ range: Range<Int>) -> [Int]? {
    switch by {
    case .probes(let probes): return probes
    case .inside:
      let probes = edits.probes(in: range)
      return probes.isEmpty ? nil : probes
    case nil:
      limit("swift-unprobed", range, Self.refused)
      return nil
    }
  }
  private func function(_ range: Range<Int>, _ name: String, _ by: By?) {
    later.append { [unowned self] in if let by = known(by, range) { records.functions.append(.init(start: range.lowerBound, end: range.upperBound, name: name, by: by)) } }
  }
  private func statement(_ range: Range<Int>, _ by: By?) {
    later.append { [unowned self] in if let by = known(by, range) { records.statements.append(.init(start: range.lowerBound, end: range.upperBound, by: by)) } }
  }
  /// What says that a block was entered.
  private func entered(_ block: some SyntaxProtocol) -> [Int]? {
    let block = Syntax(block)
    if let first = firsts[block.id] { return first }
    if case .inside = entries[block.id] {
      let probes = edits.probes(in: block.range)
      return probes.isEmpty ? nil : probes
    }
    return nil
  }
  private func decision(_ kind: String, _ range: Range<Int>, _ found: Logic?, yes: [Int]?, no: [Int]?) {
    guard let yes, let no else { return limit("swift-unprobed", range, Self.refused) }
    let leaves = found?.leaves ?? []
    var ends: [Records.End] = []
    // A probe tells of so many at once.
    let wide = leaves.count > 24
    if wide { limit("swift-decision-too-wide", range, "more than 24 conditions, so only what the decision came to is observed, not whether each condition decided it") }
    if let found, leaves.count > 1, !wide {
      guard let told = every(found, leaves, yes: yes) else {
        let missing = leaves.contains { $0.no == nil }
        limit("swift-conditions-together", range, missing ? Self.refused : "its conditions can be told apart only by a variable, and there is no place for one")
        records.decisions.append(.init(kind: kind, start: range.lowerBound, end: range.upperBound, conditions: [], ends: [], yes: yes, no: no))
        return
      }
      ends = told
    }
    records.decisions.append(.init(kind: kind, start: range.lowerBound, end: range.upperBound, conditions: leaves.count > 1 && !wide ? leaves.map { [$0.shown.lowerBound, $0.shown.upperBound] } : [], ends: ends, yes: yes, no: no))
  }
  /// Every way through a decision with the probe that says it was taken.
  private func every(_ found: Logic, _ leaves: [Leaf], yes: [Int]) -> [Records.End]? {
    if let probes = mixed[ObjectIdentifier(leaves[0])] {
      return zip(found.ways, probes...).map { way, probe in .init(by: [probe], outcome: way.outcome, values: values(way, leaves)) }
    }
    let ways = found.ways
    var ends: [Records.End] = []
    for way in ways {
      if way.told, let last = way.steps.last {
        guard let by = last.value ? last.leaf.yes : last.leaf.no, ways.filter({ $0.told && $0.steps.last?.leaf === last.leaf && $0.steps.last?.value == last.value }).count == 1 else { return nil }
        ends.append(.init(by: by, outcome: way.outcome, values: values(way, leaves)))
      } else if way.outcome, ways.filter(\.outcome).count == 1 {
        // A pattern held last, and only then did the code behind it run.
        ends.append(.init(by: yes, outcome: true, values: values(way, leaves)))
      }
    }
    return ends
  }
  private func values(_ way: Logic.Way, _ leaves: [Leaf]) -> [Int] {
    leaves.map { leaf in way.steps.first { $0.leaf === leaf }.map { $0.value ? 1 : 0 } ?? -1 }
  }
  private func text(_ node: some SyntaxProtocol) -> String { node.trimmedDescription.split(separator: "\n").map { $0.trimmingPrefix { $0 == " " || $0 == "\t" } }.joined(separator: " ") }

  /// The start of a call of one of the probes.
  private func probe(_ name: String, _ id: Int, _ count: Int = 1) -> [Part] {
    guard let lookup = frames.last?.lookup else { return [.text("__sc_\(name)("), .id(id, count)] }
    lookup.probes += 1
    return [.probe(name, lookup), .id(id, count)]
  }
  private func reached(_ id: Int) -> [Part] {
    let lookup = frames.last?.lookup
    lookup?.probes += 1
    return [.hit(id, lookup)]
  }
  /// The same as a statement. The compiler takes a sixth longer for the declaration.
  private func hit(_ id: Int) -> [Part] { (frames.last?.content ?? true ? [.text("let _ = ")] : []) + reached(id) }

  // MARK: Blocks

  override func visit(_ node: CodeBlockItemListSyntax) -> SyntaxVisitorContinueKind {
    guard let parent = node.parent, script || !topLevel(node) else { return .visitChildren }
    if let at = opening(parent) {
      let one = node.count == 1 && value(parent)
      // A body that is one value has no place for a variable: its probes look for themselves.
      frames.append(Frame(list: node.id, at: at, lookup: Lookup(direct: one && !(node.first?.expression?.isBranching == true && Returns.check(node))), content: Body.around(node).takesContent))
    }
    block(node, owner: parent)
    return .visitChildren
  }

  override func visitPost(_ node: CodeBlockItemListSyntax) {
    guard let frame = frames.last, frame.list == node.id else { return }
    frames.removeLast()
    bodies.append(frame)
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
    /// Whether nothing was run yet that says so, and what said so first.
    var fresh = true, first: By? = nil
    var passed: SyntaxIdentifier? = nil
    var before: CodeBlockItemSyntax? = nil
    for item in items {
      if case .decl(let decl) = item.item, !decl.is(VariableDeclSyntax.self), !decl.is(IfConfigDeclSyntax.self), !decl.is(MacroExpansionDeclSyntax.self) { continue }
      if case .decl(let decl) = item.item, decl.is(IfConfigDeclSyntax.self) {
        if fresh { first = .inside; fresh = false }
        if Leaves.check(item) { current = nil; before = item }
        continue
      }
      let key = "s:\(item.start)"
      if current == nil {
        if single, let expr = item.expression, !expr.isAssignment, !expr.isNever, !expr.isDelegation, !(expr.isBranching && Returns.check(items)) {
          if expr.isBranching {
            first = .inside
            fresh = false
            statement(item.item.range, .inside)
            continue
          }
          if returns(owner, expr), let group = edits.group(key) {
            let id = slot()
            edits.before(item.start, [.begin(group)] + reached(id) + [.text("; return "), .end(group)])
            current = [id]
            frames.last?.lookup.direct = false
          } else if !expr.is(ClosureExprSyntax.self), let group = edits.group("S:\(item.start)") {
            let id = slot()
            edits.wrap(expr.range, group, [.text(moves ? "__sc_w(" : "__sc_v(")] + reached(id) + [.text(", ")], [.text(")")])
            current = [id]
          }
        } else if let group = edits.group(key) {
          let id = slot()
          edits.before(item.start, [.begin(group)] + hit(id) + [.text("; "), .end(group)])
          current = [id]
          placed[id] = frames.last?.lookup
          if let before { spare.append((id, { [unowned self] in after(before) })) }
        }
      }
      if fresh {
        first = current.map(By.probes)
        fresh = false
        if let current { firsts[owner.id] = current }
      }
      if let guarded = passed, let current { passes[guarded] = current }
      passed = nil
      statement(item.item.range, current.map(By.probes))
      if let loop = item.item.as(WhileStmtSyntax.self) { passes[Syntax(loop).id] = current }
      if Leaves.check(item) { current = nil }
      if let guarded = item.item.as(GuardStmtSyntax.self) {
        // What follows says that the condition held.
        current = nil
        passed = Syntax(guarded).id
      }
      if current == nil { before = item }
    }
    if let last = items.last, last.item.is(ReturnStmtSyntax.self) || last.item.is(ThrowStmtSyntax.self) || last.item.is(BreakStmtSyntax.self) || last.item.is(ContinueStmtSyntax.self) || last.expression?.isNever == true {
      ends[owner.id] = { [] }
    } else if let current {
      ends[owner.id] = { current }
    } else if let before {
      ends[owner.id] = { [unowned self] in after(before) }
    }
    if branches, let guarded = passed, let last = items.last(where: { $0.item.is(GuardStmtSyntax.self) }), let group = edits.group("p:\(last.stop)") {
      let id = slot()
      edits.after(last.stop, [.begin(group), .text("; ")] + hit(id) + [.end(group)])
      passes[guarded] = [id]
    }
    entry(owner, items, first)
  }

  /// What says that a statement which can be left was run to its end.
  private func after(_ item: CodeBlockItemSyntax) -> [Int]? {
    if let branch = item.expression?.as(IfExprSyntax.self) { return after(branch) }
    if let loop = item.item.as(WhileStmtSyntax.self) { return Breaks.check(loop.body) ? nil : failed[Syntax(loop).id] }
    if let guarded = item.item.as(GuardStmtSyntax.self) { return held[Syntax(guarded).id] }
    return nil
  }
  private func after(_ node: IfExprSyntax) -> [Int]? {
    guard let yes = ends[Syntax(node.body).id]?() else { return nil }
    switch node.elseBody {
    case .codeBlock(let block): return ends[Syntax(block).id]?().map { yes + $0 }
    case .ifExpr(let next): return after(next).map { yes + $0 }
    case nil: return (firsts[Syntax(node).id] ?? failed[Syntax(node).id]).map { yes + $0 }
    }
  }

  /// Whether a block's only expression may be its value.
  private func value(_ owner: Syntax) -> Bool {
    if owner.is(ClosureExprSyntax.self) || owner.is(AccessorBlockSyntax.self) { return true }
    if owner.is(SwitchCaseSyntax.self) { return owner.parent?.parent?.as(SwitchExprSyntax.self).map { ExprSyntax($0).isGiven } ?? true }
    if owner.is(IfConfigClauseSyntax.self) { return true }
    guard let block = owner.as(CodeBlockSyntax.self), let parent = block.parent else { return false }
    if let branch = parent.as(IfExprSyntax.self) { return ExprSyntax(branch).isGiven }
    if let accessor = parent.as(AccessorDeclSyntax.self) { return ["get", "unsafeAddress", "unsafeMutableAddress", "borrow", "mutate"].contains(accessor.accessorSpecifier.text) }
    if let function = parent.as(FunctionDeclSyntax.self) {
      let type = function.signature.returnClause?.type.trimmedDescription
      return type != nil && type != "Void" && type != "()"
    }
    return false
  }

  /// Whether a block's value can be given with `return`. In a closure that would change how its type
  /// is found, and `some` results may come from a result builder, which a `return` turns off.
  private func returns(_ owner: Syntax, _ value: ExprSyntax) -> Bool {
    if owner.is(ClosureExprSyntax.self) {
      // The type of `type(of:)` is lost on the way through a wrapper.
      // A wrapper takes only values that can be copied and kept.
      return value.is(ClosureExprSyntax.self) || value.as(FunctionCallExprSyntax.self).map { $0.name == "type" && $0.arguments.first?.label?.text == "of" } ?? false || strict(owner)
    }
    if let accessor = owner.as(AccessorBlockSyntax.self) { return !opaque(Syntax(accessor)) }
    if let function = owner.parent?.as(FunctionDeclSyntax.self) { return function.signature.returnClause.map { !$0.type.is(SomeOrAnyTypeSyntax.self) } ?? false && !builds(function.attributes) && !project.built.contains(function.name.text) }
    if let accessor = owner.parent?.as(AccessorDeclSyntax.self) { return !opaque(Syntax(accessor)) }
    return false
  }
  /// Whether the function around works with values that cannot be copied or may not be kept.
  private func strict(_ node: Syntax) -> Bool {
    var at = node.parent
    while let here = at {
      if let function = here.as(FunctionDeclSyntax.self) {
        let text = (function.genericParameterClause?.description ?? "") + (function.genericWhereClause?.description ?? "")
        return text.contains("~Copyable") || text.contains("~Escapable")
      }
      if here.is(MemberBlockSyntax.self) { return false }
      at = here.parent
    }
    return false
  }
  /// Whether one of the attributes may name a result builder: those are types.
  private func builds(_ attributes: AttributeListSyntax) -> Bool {
    attributes.contains { $0.as(AttributeSyntax.self).map { ($0.attributeName.trimmedDescription.first?.isUppercase ?? false) && $0.attributeName.trimmedDescription != "MainActor" } ?? true }
  }
  private func opaque(_ node: Syntax) -> Bool {
    var at = node.parent
    while let here = at {
      if let binding = here.as(PatternBindingSyntax.self) { return binding.typeAnnotation?.type.is(SomeOrAnyTypeSyntax.self) ?? false || project.built.contains(binding.pattern.trimmedDescription) }
      if here.is(SubscriptDeclSyntax.self) || here.is(MemberBlockSyntax.self) { return false }
      at = here.parent
    }
    return false
  }

  /// Records a function whose body this is, and what says that the body was entered.
  private func entry(_ owner: Syntax, _ items: CodeBlockItemListSyntax, _ first: By?) {
    let holder = owner.is(CodeBlockSyntax.self) ? owner.parent ?? owner : owner
    var by = first
    // An empty body still runs.
    if by == nil, items.isEmpty, let close = owner.as(CodeBlockSyntax.self)?.rightBrace, let group = edits.group("e:\(owner.start)") {
      let id = slot()
      edits.before(close.start, [.begin(group)] + hit(id) + [.text("; "), .end(group)])
      by = .probes([id])
      firsts[owner.id] = [id]
    }
    entries[owner.id] = by
    if let name = named(holder) {
      // `{ }` as a value has nothing to run.
      if items.isEmpty, by == nil, holder.is(ClosureExprSyntax.self) { return }
      // It begins at its own words, and not at the attributes above them.
      let attributes = holder.asProtocol((any WithAttributesSyntax).self)?.attributes
      let start = attributes?.lastToken(viewMode: .sourceAccurate)?.nextToken(viewMode: .sourceAccurate)?.range.lowerBound
      function((start ?? holder.range.lowerBound)..<holder.range.upperBound, name, by)
    }
  }
  private func named(_ holder: Syntax) -> String? {
    if let function = holder.as(FunctionDeclSyntax.self) { return function.name.text }
    if holder.is(InitializerDeclSyntax.self) { return "init" }
    if holder.is(DeinitializerDeclSyntax.self) { return "deinit" }
    if let accessor = holder.as(AccessorDeclSyntax.self) { return property(holder) + accessor.accessorSpecifier.text }
    if holder.is(AccessorBlockSyntax.self) { return property(holder) + "get" }
    return holder.is(ClosureExprSyntax.self) ? "closure" : nil
  }
  private func property(_ accessor: Syntax) -> String {
    var at = accessor.parent
    while let here = at {
      if let binding = here.as(PatternBindingSyntax.self) { return binding.pattern.trimmedDescription + "." }
      if here.is(SubscriptDeclSyntax.self) { return "subscript." }
      at = here.parent
    }
    return ""
  }

  // MARK: Conditions

  /// What an expression decides by, before a probe is written.
  private func logic(_ expr: ExprSyntax) -> Logic {
    decided.insert(expr.id)
    if let infix = expr.as(InfixOperatorExprSyntax.self), let op = infix.operator.as(BinaryOperatorExprSyntax.self)?.operator.text, op == "&&" || op == "||" {
      let left = logic(infix.leftOperand), right = logic(infix.rightOperand)
      return op == "&&" ? .and(left, right) : .or(left, right)
    }
    if let tuple = expr.as(TupleExprSyntax.self), tuple.elements.count == 1, let only = tuple.elements.first, only.label == nil { return logic(only.expression) }
    if let prefix = expr.as(PrefixOperatorExprSyntax.self), prefix.operator.text == "!" { return .not(logic(prefix.expression)) }
    if let inner = expr.as(TryExprSyntax.self), inner.questionOrExclamationMark == nil, joined(inner.expression) { return logic(inner.expression) }
    if let inner = expr.as(AwaitExprSyntax.self), joined(inner.expression) { return logic(inner.expression) }
    if let literal = expr.as(BooleanLiteralExprSyntax.self) { return .literal(literal.literal.text == "true") }
    return .leaf(Leaf(expr.range, .value))
  }

  private func joined(_ expr: ExprSyntax) -> Bool {
    if let infix = expr.as(InfixOperatorExprSyntax.self), let op = infix.operator.as(BinaryOperatorExprSyntax.self)?.operator.text { return op == "&&" || op == "||" }
    return expr.as(AwaitExprSyntax.self).map { joined($0.expression) } ?? expr.as(TupleExprSyntax.self).map { $0.elements.count == 1 } ?? false
  }

  /// The first probe of the ways through a decision, by its first condition, where one condition can be come to in several ways.
  private var mixed: [ObjectIdentifier: Int] = [:]
  private var variables = 0

  /// Writes the probes of a decision's conditions.
  private func place(_ found: Logic) {
    let leaves = found.leaves, count = found.count
    if leaves.count > 1, leaves.count <= 32, count.yes + count.no <= 64, let frame = frames.last, !frame.lookup.direct {
      let ways = found.ways
      let last = ways.filter { $0.told }.compactMap(\.steps.last).map { "\($0.leaf.range.lowerBound) \($0.value)" }
      if Set(last).count < last.count, ways.allSatisfy(\.told), let group = edits.group("m:\(leaves[0].range.lowerBound)") {
        // Which way was gone is known only by what was seen on it: a variable keeps that.
        let first = slot(ways.count), name = "__sc_w\(variables)"
        variables += 1
        let table = ways.map { way in values(way, leaves).map { ["-", "0", "1"][$0 + 1] }.joined() }.joined()
        edits.after(frame.at, [.text(" var \(name): UInt64 = 0;")])
        for (at, leaf) in leaves.enumerated() {
          write(leaf, group, { probe($0, first, ways.count) + [.text(", &\(name), \(at), \(leaves.count), \"\(table)\"")] }, "m", "n")
        }
        mixed[ObjectIdentifier(leaves[0])] = first
        return
      }
    }
    for leaf in leaves {
      let (start, stop) = (leaf.range.lowerBound, leaf.range.upperBound)
      guard let group = edits.group("c:\(start):\(stop)") else { continue }
      let id = slot(2)
      write(leaf, group, { probe($0, id, 2) }, "c", "o")
      leaf.no = [id]
      leaf.yes = [id + 1]
    }
  }
  private func write(_ leaf: Leaf, _ group: Int, _ call: (String) -> [Part], _ value: String, _ optional: String) {
    switch leaf.form {
    case .value: edits.wrap(leaf.range, group, call(value) + [.text(", ")], [.text(")")])
    case .optional: edits.wrap(leaf.range, group, call(optional) + [.text(", ")], [.text(")")])
    case .itself(let before): edits.before(before, [.begin(group)] + call(value) + [.text(", self != nil), "), .end(group)])
    case .short(let name, let at): edits.after(at, [.begin(group), .text(" = ")] + call(optional) + [.text(", \(name))"), .end(group)])
    }
  }
  /// The probes that say how a decision came out.
  private func outcome(_ found: Logic, _ value: Bool) -> [Int]? {
    if let first = found.leaves.first, let probe = mixed[ObjectIdentifier(first)] { return zip(found.ways, probe...).filter { $0.0.outcome == value }.map(\.1) }
    return found.exits(value)
  }

  /// A decision that is a value: `repeat … while`, `where`, `? :`, and `&&` or `||` by themselves.
  private func decision(_ kind: String, _ expr: ExprSyntax) {
    let found = logic(expr)
    if found.leaves.isEmpty { return }
    place(found)
    let range = expr.range
    later.append { [unowned self] in
      let yes = outcome(found, true), no = outcome(found, false)
      // One of the sides is not there where a literal rules it out.
      if found.count.yes == 0 || found.count.no == 0 { return }
      decision(kind, range, found, yes: yes, no: no)
    }
  }

  /// The conditions of an `if`, `guard` or `while`: all must hold, in order.
  private func logic(_ list: ConditionElementListSyntax) -> Logic {
    var all: Logic? = nil
    for element in list {
      var one = Logic.unknown
      switch element.condition {
      case .expression(let expr): one = logic(expr)
      case .optionalBinding(let binding):
        if let name = binding.pattern.as(IdentifierPatternSyntax.self), name.identifier.text == "self", ["self", nil].contains(binding.initializer?.value.trimmedDescription) {
          one = .leaf(Leaf(name.range, .itself(before: element.start), shown: element.condition.range))
        } else if let value = binding.initializer?.value {
          one = .leaf(Leaf(value.range, .optional, shown: element.condition.range))
        } else if let name = binding.pattern.as(IdentifierPatternSyntax.self)?.identifier {
          one = .leaf(Leaf(name.range, .short(name.text, at: binding.typeAnnotation?.stop ?? name.stop), shown: element.condition.range))
        }
      case .matchingPattern, .availability: break
      }
      all = all.map { .and($0, one) } ?? one
    }
    return all ?? .unknown
  }

  /// Whether the code on the two sides of a statement can say how its only condition came out.
  private func alone(_ list: ConditionElementListSyntax) -> Bool {
    guard list.count == 1, let only = list.first else { return false }
    guard case .expression(var expr) = only.condition else { return true }
    while true {
      if joined(expr) || expr.is(BooleanLiteralExprSyntax.self) { return false }
      decided.insert(expr.id)
      if let tuple = expr.as(TupleExprSyntax.self), tuple.elements.count == 1, let inner = tuple.elements.first, inner.label == nil { expr = inner.expression }
      else if let prefix = expr.as(PrefixOperatorExprSyntax.self), prefix.operator.text == "!" { expr = prefix.expression }
      else { return true }
    }
  }

  /// What says that an `if` was looked at: either side was.
  private func sides(_ node: IfExprSyntax) -> [Int]? {
    if let found = looked[node.id] { return found }
    guard let yes = entered(node.body), let no = otherwise(node) else { return nil }
    return yes + no
  }
  private func otherwise(_ node: IfExprSyntax) -> [Int]? {
    switch node.elseBody {
    case .codeBlock(let block): return entered(block)
    case .ifExpr(let next): return sides(next)
    case nil: return firsts[Syntax(node).id]
    }
  }
  /// The probes of the first condition of an `if` that has them.
  private var looked: [SyntaxIdentifier: [Int]] = [:]
  /// Gives an `if` without one an `else` that says so.
  private func addElse(_ node: IfExprSyntax) {
    guard node.elseBody == nil, !Body.around(node).mayBuild, let group = edits.group("i:\(node.stop)") else { return }
    let id = slot()
    edits.after(node.stop, [.begin(group), .text(" else { ")] + hit(id) + [.text(" }"), .end(group)])
    firsts[Syntax(node).id] = [id]
  }

  override func visit(_ node: IfExprSyntax) -> SyntaxVisitorContinueKind {
    guard branches else { return .visitChildren }
    let list = node.conditions
    if alone(list) {
      addElse(node)
      if node.elseBody != nil || firsts[Syntax(node).id] != nil {
        later.append { [unowned self] in decision("if", list.range, nil, yes: entered(node.body), no: otherwise(node)) }
        return .visitChildren
      }
    }
    let all = logic(list)
    place(all)
    looked[node.id] = all.entry
    let yes = outcome(all, true), no = outcome(all, false)
    failed[Syntax(node).id] = no
    if no == nil { addElse(node) }
    later.append { [unowned self] in
      instead(of: node.body, yes)
      if case .codeBlock(let block) = node.elseBody { instead(of: block, no) }
      if constant(all) { return }
      decision("if", list.range, all, yes: yes ?? entered(node.body), no: no ?? otherwise(node))
    }
    return .visitChildren
  }
  /// `if true`, `while true`: nothing is decided.
  private func constant(_ found: Logic) -> Bool { found.count.yes == 0 || found.count.no == 0 }

  override func visit(_ node: GuardStmtSyntax) -> SyntaxVisitorContinueKind {
    guard branches else { return .visitChildren }
    let list = node.conditions
    if alone(list) {
      later.append { [unowned self] in decision("guard", list.range, nil, yes: passes[Syntax(node).id], no: entered(node.body)) }
      return .visitChildren
    }
    let all = logic(list)
    place(all)
    let yes = outcome(all, true), no = outcome(all, false)
    held[Syntax(node).id] = yes
    later.append { [unowned self] in
      instead(of: node.body, no)
      if constant(all) { return }
      decision("guard", list.range, all, yes: yes ?? passes[Syntax(node).id], no: no ?? entered(node.body))
    }
    return .visitChildren
  }
  override func visit(_ node: WhileStmtSyntax) -> SyntaxVisitorContinueKind {
    guard branches else { return .visitChildren }
    let list = node.conditions
    // A loop whose body never leaves it ends only when its condition fails.
    if !Leaves.check(node), passes[Syntax(node).id] != nil, alone(list) {
      later.append { [unowned self] in decision("while", list.range, nil, yes: entered(node.body), no: passes[Syntax(node).id]) }
      return .visitChildren
    }
    let all = logic(list)
    place(all)
    let yes = outcome(all, true), no = outcome(all, false)
    failed[Syntax(node).id] = no
    later.append { [unowned self] in
      instead(of: node.body, yes)
      if constant(all) { return }
      // A pattern that ends a loop which can be left some other way too says nothing by itself.
      decision("while", list.range, all, yes: yes ?? entered(node.body), no: no)
    }
    return .visitChildren
  }
  override func visit(_ node: RepeatStmtSyntax) -> SyntaxVisitorContinueKind { if branches { decision("repeat", node.condition) }; return .visitChildren }
  override func visit(_ node: WhereClauseSyntax) -> SyntaxVisitorContinueKind { if branches { decision("where", node.condition) }; return .visitChildren }
  override func visit(_ node: TernaryExprSyntax) -> SyntaxVisitorContinueKind {
    guard branches else { return .visitChildren }
    if inBody(node) { decision("conditional", node.condition) } else { outside(node) }
    return .visitChildren
  }
  override func visit(_ node: InfixOperatorExprSyntax) -> SyntaxVisitorContinueKind {
    guard branches else { return .visitChildren }
    guard let op = node.operator.as(BinaryOperatorExprSyntax.self)?.operator.text, ["&&", "||", "??"].contains(op) else { return .visitChildren }
    if !inBody(node) { outside(node); return .visitChildren }
    if op != "??" {
      if !decided.contains(node.id) { if own(node) { leave(ExprSyntax(node)) } else { decision("logical", ExprSyntax(node)) } }
      return .visitChildren
    }
    guard let group = edits.group("n:\(node.rightOperand.start)") else { limit("swift-unprobed", node.range, Self.refused); return .visitChildren }
    let id = slot(2)
    edits.wrap(node.leftOperand.range, group, probe("o", id, 2) + [.text(", ")], [.text(")")])
    records.branches.append(.init(kind: "nil-coalescing", start: node.start, end: node.stop, arms: [.init(key: "nil", label: "nil", by: [id]), .init(key: "value", label: "not nil", by: [id + 1])]))
    return .visitChildren
  }
  /// A branch in a default argument or in the first value of a property.
  private func outside(_ node: some SyntaxProtocol) {
    if decided.insert(node.id).inserted { limit("swift-initial-value", node.range, "it is not in the body of a function, where a probe could stand") }
  }

  override func visit(_ node: ForStmtSyntax) -> SyntaxVisitorContinueKind {
    guard branches else { return .visitChildren }
    // Whether a loop had nothing to go through, only a variable can say.
    var none: [Int]? = nil
    let item = node.parent?.as(LabeledStmtSyntax.self).map(Syntax.init) ?? Syntax(node)
    if !Body.mayBuildLoop(at: node), item.parent?.is(CodeBlockItemSyntax.self) == true, let group = edits.group("z:\(node.start)") {
      let id = slot(), name = "__sc_n\(variables)"
      variables += 1
      edits.before(item.start, [.begin(group), .text("var \(name) = true; "), .end(group)])
      edits.after(node.body.leftBrace.stop, [.begin(group), .text(" \(name) = false;"), .end(group)])
      edits.after(item.stop, [.begin(group), .text("; if \(name) { ")] + hit(id) + [.text(" }"), .end(group)])
      none = [id]
    }
    let range = node.forKeyword.start..<max(node.whereClause?.stop ?? 0, node.sequence.stop)
    later.append { [unowned self] in
      guard let none, let some = entered(node.body) else { return limit("swift-unprobed", range, Self.refused) }
      records.branches.append(.init(kind: "for-each", start: range.lowerBound, end: range.upperBound, arms: [.init(key: "zero", label: "zero iterations", by: none), .init(key: "entered", label: "entered", by: some)]))
    }
    return .visitChildren
  }

  override func visit(_ node: SwitchExprSyntax) -> SyntaxVisitorContinueKind {
    guard branches else { return .visitChildren }
    var cases: [SwitchCaseSyntax] = []
    func add(_ list: SwitchCaseListSyntax) {
      for element in list {
        switch element {
        case .switchCase(let one): cases.append(one)
        case .ifConfigDecl(let choice): if let inside = choice.activeClause(in: config).clause?.elements?.as(SwitchCaseListSyntax.self) { add(inside) }
        }
      }
    }
    add(node.cases)
    let range = node.switchKeyword.start..<node.subject.stop
    later.append { [unowned self] in
      var arms: [Records.Arm] = []
      for (at, one) in cases.enumerated() {
        guard let by = entered(one) else { return limit("swift-unprobed", range, Self.refused) }
        let label = String(text(one.label).drop { $0 == " " })
        arms.append(.init(key: one.label.is(SwitchDefaultLabelSyntax.self) ? "default" : "case-\(at)", label: label.hasSuffix(":") ? String(label.dropLast()) : label, by: by))
      }
      if arms.count > 1 { records.branches.append(.init(kind: "switch", start: range.lowerBound, end: range.upperBound, arms: arms)) }
    }
    return .visitChildren
  }

  /// `&&` and `||` of a library's own types, as in `.email && .count(8...)`, are not conditions.
  private func own(_ node: InfixOperatorExprSyntax) -> Bool {
    if implicit(ExprSyntax(node)) { return true }
    var at = node.parent
    while let here = at {
      if let function = here.as(FunctionDeclSyntax.self) { return function.name.text == "&&" || function.name.text == "||" }
      if here.is(MemberBlockSyntax.self) { return false }
      at = here.parent
    }
    return false
  }
  private func implicit(_ expr: ExprSyntax) -> Bool {
    if let infix = expr.as(InfixOperatorExprSyntax.self), let op = infix.operator.as(BinaryOperatorExprSyntax.self)?.operator.text { return (op == "&&" || op == "||") && (implicit(infix.leftOperand) || implicit(infix.rightOperand)) }
    if let prefix = expr.as(PrefixOperatorExprSyntax.self), prefix.operator.text == "!" { return implicit(prefix.expression) }
    if let tuple = expr.as(TupleExprSyntax.self), tuple.elements.count == 1, let only = tuple.elements.first { return implicit(only.expression) }
    if let call = expr.as(FunctionCallExprSyntax.self) { return implicit(call.calledExpression) }
    return expr.as(MemberAccessExprSyntax.self).map { $0.base == nil } ?? false
  }
  private func leave(_ expr: ExprSyntax) {
    decided.insert(expr.id)
    if let infix = expr.as(InfixOperatorExprSyntax.self) { leave(infix.leftOperand); leave(infix.rightOperand) }
    if let tuple = expr.as(TupleExprSyntax.self) { for element in tuple.elements { leave(element.expression) } }
  }

  /// Default arguments, stored properties and attributes are left alone.
  private func inBody(_ node: some SyntaxProtocol) -> Bool {
    var at = node.parent
    while let here = at {
      if here.is(CodeBlockItemListSyntax.self) { return script || !topLevel(here.cast(CodeBlockItemListSyntax.self)) }
      if here.is(MemberBlockSyntax.self) || here.is(AttributeSyntax.self) || here.is(FunctionParameterSyntax.self) || here.is(EnumCaseElementSyntax.self) { return false }
      at = here.parent
    }
    return false
  }

  // MARK: What to leave alone

  override func visit(_ node: MemberBlockItemSyntax) -> SyntaxVisitorContinueKind { called(node.decl) }
  override func visit(_ node: CodeBlockItemSyntax) -> SyntaxVisitorContinueKind {
    if case .decl(let decl) = node.item { return called(decl) }
    return .visitChildren
  }
  /// What nothing may call cannot be tested either, and the compiler makes no code for it.
  private func called(_ decl: DeclSyntax) -> SyntaxVisitorContinueKind { decl.isUnavailable ? .skipChildren : .visitChildren }

  /// What is not compiled is not there.
  override func visit(_ node: IfConfigDeclSyntax) -> SyntaxVisitorContinueKind {
    if let elements = node.activeClause(in: config).clause?.elements { walk(elements) }
    return .skipChildren
  }
  override func visit(_ node: FunctionParameterSyntax) -> SyntaxVisitorContinueKind {
    if node.defaultValue?.hasClosure == true { shown = true }
    return .visitChildren
  }
  override func visit(_ node: MacroExpansionExprSyntax) -> SyntaxVisitorContinueKind { macro(node) }
  override func visit(_ node: MacroExpansionDeclSyntax) -> SyntaxVisitorContinueKind { macro(node) }
  private func macro(_ node: some SyntaxProtocol) -> SyntaxVisitorContinueKind {
    if node.hasClosure { limit("swift-macro", node.range, "a macro is given the code as it is written") }
    return .skipChildren
  }
  override func visit(_ node: AttributeSyntax) -> SyntaxVisitorContinueKind { .skipChildren }
  /// The whole body is a group too: an error that no single edit explains takes it out.
  private func body(_ block: (some SyntaxProtocol)?) -> SyntaxVisitorContinueKind {
    guard let block else { return .visitChildren }
    guard let group = edits.group("f:\(block.start)") else { limit("swift-unprobed", block.range, Self.refused); return .skipChildren }
    edits.wrap(block.range, group, [], [])
    return .visitChildren
  }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }
  override func visit(_ node: InitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }
  override func visit(_ node: DeinitializerDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }
  override func visit(_ node: AccessorDeclSyntax) -> SyntaxVisitorContinueKind { body(node.body) }
  override func visit(_ node: AccessorBlockSyntax) -> SyntaxVisitorContinueKind {
    if case .getter = node.accessors { return body(node) }
    return .visitChildren
  }
}
