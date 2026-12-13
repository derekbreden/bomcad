// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "BomcadMobileCore",
    platforms: [
        .iOS(.v17),
        .macOS(.v14),
    ],
    products: [
        .library(
            name: "BomcadMobileCore",
            targets: ["BomcadMobileCore"]
        ),
    ],
    targets: [
        .target(
            name: "BomcadMobileCore",
            swiftSettings: [
                .swiftLanguageMode(.v6),
            ]
        ),
        .testTarget(
            name: "BomcadMobileCoreTests",
            dependencies: ["BomcadMobileCore"],
            swiftSettings: [
                .swiftLanguageMode(.v6),
            ]
        ),
    ]
)
