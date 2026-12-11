// swift-tools-version: 6.2
import PackageDescription

// The engine is a Rust static library built by cargo into the repository's target folder.
let engineLibrary = Context.packageDirectory + "/../../../target/release"

let areas = ["Catalog", "Part3D", "PartPrint", "PartFit", "Details", "Places", "Agents"]

let package = Package(
    name: "BomcadKit",
    platforms: [.macOS(.v26)],
    products: [
        .library(name: "BomcadKit", targets: ["Engine", "Design", "Stage"] + areas)
    ],
    targets: [
        .target(
            name: "CBomcad",
            linkerSettings: [
                .unsafeFlags(["-L" + engineLibrary]),
                .linkedLibrary("bomcad_ffi"),
                .linkedLibrary("c++"),
                .linkedFramework("Metal"),
                .linkedFramework("QuartzCore"),
                .linkedFramework("CoreGraphics"),
                .linkedFramework("Foundation"),
            ]
        ),
        .target(name: "Engine", dependencies: ["CBomcad"]),
        .target(name: "Design"),
        .target(name: "Stage", dependencies: ["Engine", "Design"]),
        .executableTarget(name: "StageDemo", dependencies: ["Stage", "Engine", "Design"]),
        .testTarget(name: "EngineTests", dependencies: ["Engine"]),
    ]
        + areas.map { .target(name: $0, dependencies: ["Engine", "Design", "Stage"]) }
        + areas.map { .executableTarget(name: $0 + "Demo", dependencies: [.target(name: $0), "Engine", "Design", "Stage"]) }
)
