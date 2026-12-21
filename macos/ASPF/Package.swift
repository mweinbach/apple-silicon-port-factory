// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "ASPF", platforms: [.macOS(.v15)],
    targets: [
        .executableTarget(name: "ASPF"),
        .testTarget(name: "ASPFTests", dependencies: ["ASPF"], resources: [.copy("Fixtures")]),
    ]
)
