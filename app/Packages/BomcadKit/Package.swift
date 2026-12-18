// swift-tools-version: 6.2
import PackageDescription

// The engine is a Rust static library built by cargo into the repository's target folder.
let engineLibrary = Context.packageDirectory + "/../../../target/release"

let areas = ["Catalog", "Part3D", "PartPrint", "PartFit", "Details", "Places", "Books", "Agents", "Remote"]

let package = Package(
    name: "BomcadKit",
    platforms: [.macOS(.v26)],
    products: [
        .library(name: "BomcadKit", targets: ["Engine", "Design", "Stage", "StepImport"] + areas)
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
                .linkedFramework("CoreFoundation"),
                .linkedFramework("Foundation"),
                .linkedFramework("ImageIO"),
                .linkedFramework("JavaScriptCore"),
                .linkedFramework("CoreML"),
                .linkedFramework("PDFKit"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("Vision"),
            ]
        ),
        .target(name: "Engine", dependencies: ["CBomcad"]),
        .target(name: "Design", dependencies: ["Engine"]),
        .target(name: "Stage", dependencies: ["Engine", "Design"]),
        .executableTarget(name: "StageDemo", dependencies: ["Stage", "Engine", "Design"]),
        .target(name: "StepImport", dependencies: ["CBomcad", "Engine"]),
        .executableTarget(name: "StepImportDemo", dependencies: ["StepImport", "Engine", "CBomcad"]),
        // A scripted hands-on pass of the built app, driven from outside it.
        .executableTarget(name: "AppPass", swiftSettings: [.swiftLanguageMode(.v5)]),
        .testTarget(name: "StepImportTests", dependencies: ["StepImport", "Engine"]),
        .testTarget(name: "EngineTests", dependencies: ["Engine"]),
        .testTarget(name: "CatalogTests", dependencies: ["Catalog", "Engine"]),
        .testTarget(name: "DetailsTests", dependencies: ["Details", "Engine"]),
        .testTarget(name: "PartFitTests", dependencies: ["PartFit", "Engine"]),
        .testTarget(name: "PlacesTests", dependencies: ["Places", "Engine", "Design"]),
        .testTarget(name: "BooksTests", dependencies: ["Books", "Engine", "Design"]),
        .testTarget(name: "PartPrintTests", dependencies: ["PartPrint", "Engine"]),
        .testTarget(name: "Part3DTests", dependencies: ["Part3D", "Stage", "Engine"]),
        .testTarget(name: "RemoteTests", dependencies: ["Remote", "Engine"]),
    ]
        + areas.map { area in
            var dependencies: [Target.Dependency] = ["Engine", "Design", "Stage"]
            if area == "Catalog" { dependencies.append(contentsOf: ["Agents", "Remote"]) }
            if area == "Details" { dependencies.append("PartFit") }
            if area == "Details" || area == "Places" { dependencies.append("PartPrint") }
            return .target(name: area, dependencies: dependencies)
        }
        + areas.map {
            // The 3D demo also stands its stage in the app's own sidebar and Details.
            .executableTarget(
                name: $0 + "Demo",
                dependencies: [.target(name: $0), "Engine", "Design", "Stage"] + ($0 == "Part3D" ? ["Catalog", "Details", "PartPrint"] : []))
        }
)
