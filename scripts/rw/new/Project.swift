#if canImport(Glibc)
import Glibc
#else
import Foundation
#endif
import SwiftSyntax

/// What has to be known about the whole project before one file is rewritten.
struct Project {
  /// Functions that never return, by name: a call that is wrapped or removed would leave a path without an end.
  var never: Set<String> = ["fatalError", "preconditionFailure", "exit", "abort", "_exit", "unreachable"]
  /// Properties and functions whose protocol names a result builder: an explicit `return` would turn it off.
  var built: Set<String> = []

  mutating func add(_ more: Project) { never.formUnion(more.never); built.formUnion(more.built) }
}
nonisolated(unsafe) var project = Project()

final class Survey: SyntaxVisitor {
  var found = Project()
  init() { super.init(viewMode: .sourceAccurate) }

  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind {
    if let type = node.signature.returnClause?.type.trimmedDescription, type == "Never" || type == "Swift.Never" { found.never.insert(node.name.text) }
    if inProtocol(node), named(node.attributes) { found.built.insert(node.name.text) }
    return .skipChildren
  }
  override func visit(_ node: VariableDeclSyntax) -> SyntaxVisitorContinueKind {
    if inProtocol(node), named(node.attributes) { for binding in node.bindings { found.built.insert(binding.pattern.trimmedDescription) } }
    return .skipChildren
  }
  private func inProtocol(_ node: some SyntaxProtocol) -> Bool { node.parent?.parent?.parent?.parent?.is(ProtocolDeclSyntax.self) ?? false }
  private func named(_ attributes: AttributeListSyntax) -> Bool {
    attributes.contains { $0.as(AttributeSyntax.self)?.attributeName.trimmedDescription.hasSuffix("Builder") ?? false }
  }
}

/// Whether other modules compile parts of this file too. Only then may they see our import, and only then does the compiler
/// want it to be public.
func shared(_ source: [UInt8]) -> Bool {
  source.withUnsafeBytes { bytes in
    guard let start = bytes.baseAddress else { return false }
    return ["inlinable", "@frozen", "@_alwaysEmitIntoClient", "@_transparent", "@backDeployed"].contains { (word: String) in memmem(start, bytes.count, word, word.utf8.count) != nil }
  }
}

extension SyntaxProtocol {
  /// Whether a closure is in here. Other modules compile those in the default arguments of public functions.
  var hasClosure: Bool { self.is(ClosureExprSyntax.self) || children(viewMode: .sourceAccurate).contains { $0.hasClosure } }
}

extension FunctionCallExprSyntax {
  /// The name of what is called: `f` in `f()`, `a.f()` and `.f()`.
  var name: String? { calledExpression.as(DeclReferenceExprSyntax.self)?.baseName.text ?? calledExpression.as(MemberAccessExprSyntax.self)?.declName.baseName.text }
}

/// A method that XCTest may run as a test, by the class it is written in.
struct Case: Encodable {
  let type, method: String
  let line: Int
}

/// Finds them. Whether the class is one of tests only the compiler knows, but no other has its methods run by XCTest.
final class Cases: SyntaxVisitor {
  private(set) var found: [Case] = []
  private var types: [String] = []
  private let source: [UInt8]
  init(_ source: [UInt8]) { self.source = source; super.init(viewMode: .sourceAccurate) }

  private func enter(_ name: String) -> SyntaxVisitorContinueKind { types.append(name); return .visitChildren }
  override func visit(_ node: ClassDeclSyntax) -> SyntaxVisitorContinueKind { enter(node.name.text) }
  override func visitPost(_ node: ClassDeclSyntax) { types.removeLast() }
  override func visit(_ node: StructDeclSyntax) -> SyntaxVisitorContinueKind { enter(node.name.text) }
  override func visitPost(_ node: StructDeclSyntax) { types.removeLast() }
  override func visit(_ node: EnumDeclSyntax) -> SyntaxVisitorContinueKind { enter(node.name.text) }
  override func visitPost(_ node: EnumDeclSyntax) { types.removeLast() }
  override func visit(_ node: ExtensionDeclSyntax) -> SyntaxVisitorContinueKind { enter(node.extendedType.trimmedDescription) }
  override func visitPost(_ node: ExtensionDeclSyntax) { types.removeLast() }
  override func visit(_ node: FunctionDeclSyntax) -> SyntaxVisitorContinueKind {
    if !types.isEmpty, node.name.text.hasPrefix("test"), node.signature.parameterClause.parameters.isEmpty {
      found.append(Case(type: types.joined(separator: "."), method: node.name.text, line: source[..<node.name.start].reduce(1) { $1 == 10 ? $0 + 1 : $0 }))
    }
    return .skipChildren
  }
}
