// swift-tools-version: 5.9

// The package for Swift. Its code is in `swift/`, and this file is here because Swift looks for it at the start of a repository.
//
// The library in Rust must be built first: `swift/build.sh`.

import CompilerPluginSupport
import PackageDescription

#if os(Linux)
let library = Target.systemLibrary(name: "CNmdb", path: "crates/nmdb-c/include")
let cargo = Context.environment["CARGO_TARGET_DIR"] ?? "\(Context.packageDirectory)/target"
let linking: [LinkerSetting] = [.linkedLibrary("nmdb_c"), .unsafeFlags(["-L\(cargo)/release"])]
#else
let library = Target.binaryTarget(name: "CNmdb", path: "swift/CNmdb.xcframework")
let linking: [LinkerSetting] = []
#endif

let package = Package(
    name: "nmdb",
    platforms: [.macOS(.v13), .iOS(.v16)],
    products: [.library(name: "Nmdb", targets: ["Nmdb"])],
    dependencies: [.package(url: "https://github.com/swiftlang/swift-syntax.git", "600.0.0"..<"700.0.0")],
    targets: [
        library,
        .macro(
            name: "NmdbMacros",
            dependencies: [
                .product(name: "SwiftSyntaxMacros", package: "swift-syntax"),
                .product(name: "SwiftCompilerPlugin", package: "swift-syntax"),
                .product(name: "SwiftDiagnostics", package: "swift-syntax"),
            ],
            path: "swift/Sources/NmdbMacros"
        ),
        .target(name: "Nmdb", dependencies: ["CNmdb", "NmdbMacros"], path: "swift/Sources/Nmdb", linkerSettings: linking),
        .testTarget(name: "NmdbTests", dependencies: ["Nmdb"], path: "swift/Tests/NmdbTests"),
    ]
)
