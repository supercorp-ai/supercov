// swift-tools-version: 6.0
import PackageDescription

let syntax: [Target.Dependency] = ["SwiftSyntax", "SwiftParser", "SwiftOperators", "SwiftIfConfig"].map { .product(name: $0, package: "swift-syntax") }

let package = Package(
  name: "tool",
  platforms: [.macOS(.v13)],
  dependencies: [.package(url: "https://github.com/swiftlang/swift-syntax.git", exact: "604.0.0")],
  targets: [
    .executableTarget(name: "ssdump", dependencies: syntax),
    .executableTarget(name: "scswift", dependencies: syntax),
  ],
  swiftLanguageModes: [.v5]
)
