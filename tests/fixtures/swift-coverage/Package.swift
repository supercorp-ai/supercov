// swift-tools-version:6.0
import PackageDescription

let package = Package(
    name: "shop",
    targets: [
        .target(name: "Shop", swiftSettings: [.define("LOUD")]),
        .executableTarget(name: "shopctl", dependencies: ["Shop"]),
        .testTarget(name: "ShopTests", dependencies: ["Shop"]),
    ]
)
