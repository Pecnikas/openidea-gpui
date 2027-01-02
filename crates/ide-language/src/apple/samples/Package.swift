// swift-tools-version:6.0
import PackageDescription

let package = Package(
    name: "App",
    dependencies: [
        .package(url: "https://github.com/apple/swift-argument-parser.git", from: "1.3.0"),
        .package(url: "https://github.com/apple/swift-collections", .upToNextMinor(from: "1.7.0")),
        .package(url: "https://github.com/apple/swift-async-algorithms", branch: "main"),
    ],
    targets: [.executableTarget(name: "App", dependencies: [
        .product(name: "ArgumentParser", package: "swift-argument-parser"),
        .product(name: "AsyncAlgorithms", package: "swift-async-algorithms")])]
)
