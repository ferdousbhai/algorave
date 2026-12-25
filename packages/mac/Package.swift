// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "AlgoraveMac",
    platforms: [
        .macOS(.v15)
    ],
    products: [
        .library(name: "AlgoraveCore", targets: ["AlgoraveCore"]),
        .executable(name: "AlgoraveApp", targets: ["AlgoraveApp"]),
    ],
    dependencies: [],
    targets: [
        .target(
            name: "AlgoraveCore",
            dependencies: []
        ),
        .executableTarget(
            name: "AlgoraveApp",
            dependencies: ["AlgoraveCore"]
        ),
        .testTarget(
            name: "AlgoraveMacTests",
            dependencies: ["AlgoraveCore"]
        ),
    ],
    swiftLanguageModes: [.v5]
)
