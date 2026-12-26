// Prints the parts of Swift files that instrumentation needs, as SwiftSyntax
// finds them: one `kind start end` line each, in bytes. `tsdump` prints the
// same facts from tree-sitter's grammar.
import Foundation
import SwiftOperators
import SwiftParser
import SwiftSyntax

final class Dump: SyntaxVisitor {
  var facts: [String] = []
  func fact(_ kind: String, _ node: some SyntaxProtocol) {
    facts.append("\(kind) \(node.positionAfterSkippingLeadingTrivia.utf8Offset) \(node.endPositionBeforeTrailingTrivia.utf8Offset)")
  }
  func fact(_ kind: String, _ first: some SyntaxProtocol, _ last: some SyntaxProtocol) {
    facts.append("\(kind) \(first.positionAfterSkippingLeadingTrivia.utf8Offset) \(last.endPositionBeforeTrailingTrivia.utf8Offset)")
  }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind { if let body = node.body { fact("body", body) }; return .visitChildren }
  override func visit(_ node: InitializerDeclSyntax) -> SyntaxVisitorContinueKind { if let body = node.body { fact("body", body) }; return .visitChildren }
  override func visit(_ node: DeinitializerDeclSyntax) -> SyntaxVisitorContinueKind { if let body = node.body { fact("body", body) }; return .visitChildren }
  override func visit(_ node: AccessorDeclSyntax) -> SyntaxVisitorContinueKind { if let body = node.body { fact("body", body) }; return .visitChildren }
  override func visit(_ node: AccessorBlockSyntax) -> SyntaxVisitorContinueKind { if case .getter = node.accessors { fact("body", node) }; return .visitChildren }
  // `#if` conditions are not code: the grammar leaves them as text.
  override func visit(_ node: IfConfigClauseSyntax) -> SyntaxVisitorContinueKind { if let elements = node.elements { walk(elements) }; return .skipChildren }
  override func visit(_ node: ClosureExprSyntax) -> SyntaxVisitorContinueKind { fact("closure", node); return .visitChildren }
  override func visit(_ node: CodeBlockItemListSyntax) -> SyntaxVisitorContinueKind {
    if node.parent?.is(SourceFileSyntax.self) != true {
      for item in node where !item.item.is(IfConfigDeclSyntax.self) && !["#error", "#warning", "#sourceLocation"].contains(where: { item.item.trimmedDescription.hasPrefix($0) }) { fact("stmt", item.item) }
    }
    return .visitChildren
  }
  override func visit(_ node: IfExprSyntax) -> SyntaxVisitorContinueKind { fact("if", node); return .visitChildren }
  override func visit(_ node: GuardStmtSyntax) -> SyntaxVisitorContinueKind { fact("guard", node); return .visitChildren }
  override func visit(_ node: WhileStmtSyntax) -> SyntaxVisitorContinueKind { fact("while", node); return .visitChildren }
  override func visit(_ node: RepeatStmtSyntax) -> SyntaxVisitorContinueKind { fact("repeat", node); return .visitChildren }
  override func visit(_ node: ForStmtSyntax) -> SyntaxVisitorContinueKind { fact("for", node); return .visitChildren }
  override func visit(_ node: SwitchExprSyntax) -> SyntaxVisitorContinueKind { fact("switch", node); return .visitChildren }
  override func visit(_ node: SwitchCaseSyntax) -> SyntaxVisitorContinueKind { facts.append("case \(node.positionAfterSkippingLeadingTrivia.utf8Offset) 0"); return .visitChildren }
  override func visit(_ node: CatchClauseSyntax) -> SyntaxVisitorContinueKind { fact("catch", node); return .visitChildren }
  override func visit(_ node: TernaryExprSyntax) -> SyntaxVisitorContinueKind {
    fact("tern-cond", node.condition); fact("tern-then", node.thenExpression); fact("tern-else", node.elseExpression)
    return .visitChildren
  }
  override func visit(_ node: InfixOperatorExprSyntax) -> SyntaxVisitorContinueKind {
    if let op = node.operator.as(BinaryOperatorExprSyntax.self)?.operator.text {
      switch op {
      case "&&", "||":
        fact(op == "&&" ? "and" : "or", node.operator); fact("bool-lhs", node.leftOperand); fact("bool-rhs", node.rightOperand)
      case "==", "!=", "<", "<=", ">", ">=", "===", "!==":
        fact("cmp", node.leftOperand, node.rightOperand)
      default: break
      }
    }
    return .visitChildren
  }
}

var paths = Array(CommandLine.arguments.dropFirst())
if paths == ["-"] { paths = []; while let line = readLine() { paths.append(line) } }
var table = OperatorTable.standardOperators
var files: [(String, SourceFileSyntax)] = []
for path in paths {
  guard let source = try? String(contentsOfFile: path, encoding: .utf8) else { continue }
  let file = Parser.parse(source: source)
  table.addSourceFile(file) { _ in }
  files.append((path, file))
}
for (path, file) in files {
  let folded = table.foldAll(file) { _ in }
  let dump = Dump(viewMode: .sourceAccurate)
  dump.walk(folded)
  print("file \(path) \(file.hasError ? 1 : 0) \(file.endPosition.utf8Offset)")
  if !dump.facts.isEmpty { print(dump.facts.joined(separator: "\n")) }
}
