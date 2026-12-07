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
            name: "ConnektClient",
            targets: ["ConnektClient"]
        ),
        .library(
            name: "ConnektClientNoOp",
            targets: ["ConnektClientNoOp"]
        ),
    ],
    targets: [
        .target(
            name: "ConnektClient",
            path: "clients/ios/Sources/Connekt",
            resources: [
                .copy("Resources/PrivacyInfo.xcprivacy"),
            ]
        ),
        .target(
            name: "ConnektClientNoOp",
            path: "clients/ios/Sources/ConnektNoOp"
        ),
        .testTarget(
            name: "ConnektTests",
            dependencies: ["ConnektClient"],
            path: "clients/ios/Tests/ConnektTests"
        ),
        .testTarget(
            name: "ConnektNoOpTests",
            dependencies: ["ConnektClientNoOp"],
            path: "clients/ios/Tests/ConnektNoOpTests"
        ),
    ]
)
