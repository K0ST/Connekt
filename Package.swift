// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Connekt",
    platforms: [
        .iOS(.v15),
        .macOS(.v13),
    ],
    products: [
        .library(
            name: "Connekt",
            targets: ["Connekt"]
        ),
        .library(
            name: "ConnektNoOp",
            targets: ["ConnektNoOp"]
        ),
    ],
    targets: [
        .target(
            name: "Connekt",
            path: "clients/ios/Sources/Connekt",
            resources: [
                .copy("Resources/PrivacyInfo.xcprivacy"),
            ]
        ),
        .target(
            name: "ConnektNoOp",
            path: "clients/ios/Sources/ConnektNoOp"
        ),
        .testTarget(
            name: "ConnektTests",
            dependencies: ["Connekt"],
            path: "clients/ios/Tests/ConnektTests"
        ),
        .testTarget(
            name: "ConnektNoOpTests",
            dependencies: ["ConnektNoOp"],
            path: "clients/ios/Tests/ConnektNoOpTests"
        ),
    ]
)
