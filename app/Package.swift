// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "Obojeno",
    platforms: [.macOS(.v26)],
    dependencies: [
        .package(url: "https://github.com/sparkle-project/Sparkle", exact: "2.10.1")
    ],
    targets: [
        .executableTarget(
            name: "Obojeno",
            dependencies: [.product(name: "Sparkle", package: "Sparkle")],
            path: "Sources/Obojeno",
            linkerSettings: [.unsafeFlags(["-Xlinker", "-rpath", "-Xlinker", "@executable_path/../Frameworks"])]
        ),
        .testTarget(name: "ObojenoTests", dependencies: ["Obojeno"], path: "Tests/ObojenoTests"),
    ]
)
