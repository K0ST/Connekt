#!/usr/bin/env bash
# Connekt Local Release & Consumer Verification Pipeline
#
# Builds, packages, publishes LOCALLY (never pushes to remote registries), and verifies
# every SDK artifact from an isolated clean consumer outside this repository:
#   1. Version consistency & SDK purity gate (zero Demo contamination)
#   2. Rust: connekt-hub .crate + connekt-hub (full & headless) release binaries
#   3. Android: MavenLocal (~/.m2) + local Maven staging (.aar, -sources.jar, .pom)
#   4. iOS: Standalone SwiftPM package + external Swift consumer test + PrivacyInfo check
#   5. npm: Hub, Client and host runtime tarballs, clean installs and live checks
#   6. Python: connekt-hub platform wheel + clean external venv install + E2E smoke test

set -euo pipefail
unset PYTHONOPTIMIZE  # The verification scripts use Python assertions.

[ -d /opt/homebrew/bin ] && export PATH="/opt/homebrew/bin:$PATH"
[ -d "$HOME/.cargo/bin" ] && export PATH="$HOME/.cargo/bin:$PATH"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT_DIR"

VERSION="$(tr -d '[:space:]' < "$ROOT_DIR/VERSION")"
if [ -z "$VERSION" ]; then
  echo "ERROR: VERSION file is empty" >&2
  exit 1
fi

HOST_OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
HOST_ARCH="$(uname -m)"
STAGE_DIR="$ROOT_DIR/dist/release/$VERSION"
TMP_VERIFY_DIR="$(mktemp -d "${TMPDIR:-/tmp}/connekt-verify.XXXXXX")"

cleanup() {
  rm -rf "$TMP_VERIFY_DIR"
}
trap cleanup EXIT

MAVEN_REPO="$HOME/.m2/repository"
if [[ $# -eq 1 && "${1:-}" == "--verify-only" ]]; then
  # A preflight must not replace artifacts already staged for this version.
  STAGE_DIR="$TMP_VERIFY_DIR/stage"
  MAVEN_REPO="$TMP_VERIFY_DIR/m2"
elif [[ $# -ne 0 ]]; then
  echo "Usage: $0 [--verify-only]" >&2
  exit 2
fi

rm -rf "$STAGE_DIR"
mkdir -p "$STAGE_DIR"/{rust,maven,ios,npm,python}

echo "=================================================================="
echo "  Connekt Local Release & Verification Pipeline  v$VERSION"
echo "  Staging dir : $STAGE_DIR"
echo "  Host target : ${HOST_OS}-${HOST_ARCH}"
echo "=================================================================="

# ------------------------------------------------------------------
# [1/6] Version consistency & core SDK purity gate
# ------------------------------------------------------------------
echo ""
echo "==> [1/6] Checking version consistency and core SDK purity..."
python3 -B "$ROOT_DIR/tools/release/check_versions.py"

# ------------------------------------------------------------------
# [2/6] Rust: connekt-hub .crate + connekt-hub full & headless release binaries
# ------------------------------------------------------------------
echo ""
echo "==> [2/6] Packaging Rust connekt-hub crate and building full + headless connekt-hub binaries..."

node "$ROOT_DIR/tools/release/build-js.mjs"

cargo package --locked --manifest-path "$ROOT_DIR/server/Cargo.toml" -p connekt-hub --allow-dirty
CRATE_FILE="$ROOT_DIR/server/target/package/connekt-hub-${VERSION}.crate"
test -f "$CRATE_FILE"
cp "$CRATE_FILE" "$STAGE_DIR/rust/"
bash "$ROOT_DIR/tools/release/verify-rust.sh" "$CRATE_FILE"

if tar -tzf "$STAGE_DIR/rust/connekt-hub-${VERSION}.crate" | grep -q "examples/"; then
  echo "ERROR: connekt-hub.crate unexpectedly contains examples/" >&2
  exit 1
fi

# Build Web Demo binary (connekt-web-demo, archived as full connekt-hub) and pure SDK runtime
cargo build --manifest-path "$ROOT_DIR/server/Cargo.toml" -p connekt-web-demo --release
FULL_BIN="$STAGE_DIR/rust/connekt-hub-${HOST_OS}-${HOST_ARCH}"
cp "$ROOT_DIR/server/target/release/connekt-web-demo" "$FULL_BIN"

# Build the pure headless SDK runtime bundled with the SDKs.
cargo build --manifest-path "$ROOT_DIR/server/Cargo.toml" -p connekt-runtime --release
HEADLESS_BIN="$STAGE_DIR/rust/connekt-hub-headless-${HOST_OS}-${HOST_ARCH}"
cp "$ROOT_DIR/server/target/release/connekt-hub" "$HEADLESS_BIN"

python3 - "$HEADLESS_BIN" "$VERSION" <<'PY'
import json, subprocess, sys, urllib.error, urllib.request

bin_path, expected_ver = sys.argv[1], sys.argv[2]
proc = subprocess.Popen(
    [
        bin_path,
        "--listen", "127.0.0.1:0",
        "--ready-json",
        "--transports", "lan",
        "--no-udp-discovery",
        "--no-bonjour",
    ],
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    text=True,
)
try:
    ready_line = proc.stdout.readline().strip()
    ready = json.loads(ready_line)
    assert ready["event"] == "ready"
    assert ready["version"] == expected_ver
    assert "web_ui" not in ready, f"unexpected web_ui field in ready payload: {ready}"
    base = ready["http_url"]

    with urllib.request.urlopen(f"{base}/api/v1/health", timeout=3) as resp:
        assert resp.status == 200
        health = json.loads(resp.read().decode("utf-8"))
        assert health["status"] == "ok"
        assert "web_ui" not in health
        assert health["version"] == expected_ver

    with urllib.request.urlopen(f"{base}/sdk/connekt-client.js", timeout=3) as resp:
        assert resp.status == 200
        js = resp.read().decode("utf-8")
        assert "ConnektClient" in js

    for blocked in ("/", "/m", "/demo/renderers.js", "/sdk/connekt-renderers.js"):
        try:
            urllib.request.urlopen(f"{base}{blocked}", timeout=3)
            raise AssertionError(f"Expected 404 for {blocked} on headless hub")
        except urllib.error.HTTPError as e:
            assert e.code == 404, f"Expected 404 for {blocked}, got {e.code}"
finally:
    proc.terminate()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()

print("OK: Headless connekt-hub release binary verified (health=ok, /sdk/connekt-client.js=200, demo routes=404).")
PY

# ------------------------------------------------------------------
# [3/6] Android: Publish to MavenLocal (~/.m2) & local staging repo + verify AAR/POM
# ------------------------------------------------------------------
echo ""
echo "==> [3/6] Publishing Android SDKs to MavenLocal & local staging repo and verifying AAR/POM..."

bash "$ROOT_DIR/tools/release/verify-android.sh" "$MAVEN_REPO" "$STAGE_DIR/maven" "$VERSION"

# ------------------------------------------------------------------
# [4/6] iOS: Stage clean SwiftPM package & verify via external Swift consumer
# ------------------------------------------------------------------
echo ""
echo "==> [4/6] Staging standalone iOS SwiftPM package and verifying external Swift consumer..."

IOS_STAGE_PKG="$STAGE_DIR/ios/Connekt-${VERSION}"
mkdir -p "$IOS_STAGE_PKG"
cp "$ROOT_DIR/clients/ios/Package.swift" "$ROOT_DIR/clients/ios/LICENSE" "$IOS_STAGE_PKG/"
cp -R "$ROOT_DIR/clients/ios/Sources" "$ROOT_DIR/clients/ios/Tests" "$IOS_STAGE_PKG/"
tar -czf "$STAGE_DIR/ios/Connekt-${VERSION}.tar.gz" -C "$STAGE_DIR/ios" "Connekt-${VERSION}"

if [ "$(uname -s)" = "Darwin" ] && command -v swift >/dev/null 2>&1; then
  SWIFT_CONSUMER="$TMP_VERIFY_DIR/swift-consumer"
  mkdir -p "$SWIFT_CONSUMER/Sources/ConsumerApp" "$SWIFT_CONSUMER/Sources/NoOpConsumerApp" "$SWIFT_CONSUMER/Tests/ConsumerTests"

  cat > "$SWIFT_CONSUMER/Package.swift" <<EOF
// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ConsumerVerify",
    platforms: [.macOS(.v13), .iOS(.v15)],
    dependencies: [
        .package(path: "$IOS_STAGE_PKG"),
    ],
    targets: [
        .target(
            name: "ConsumerApp",
            dependencies: [.product(name: "ConnektClient", package: "Connekt-${VERSION}")]
        ),
        .target(
            name: "NoOpConsumerApp",
            dependencies: [.product(name: "ConnektClientNoOp", package: "Connekt-${VERSION}")]
        ),
        .testTarget(
            name: "ConsumerTests",
            dependencies: ["ConsumerApp", "NoOpConsumerApp"]
        ),
    ]
)
EOF

  cat > "$SWIFT_CONSUMER/Sources/ConsumerApp/App.swift" <<'EOF'
import ConnektClient
import Foundation

public func verifyConnektApi() -> Bool {
    let payload = Payload.of("hello")
    var config = ConnektConfig()
    config.transports = [.lan, .usb]
    config.pairing = PairingConfig(mode: .optional)
    let client = ConnektClient(config: config)
    guard client.connection.active == nil else { return false }
    let options = FileSendOptions(meta: ["purpose": "test"])
    let subscription = client.channel("files").onFile { file in
        guard file.meta == options.meta else { return await file.reject() }
        let _: URL = try await file.save(maxBytes: 1024)
    }
    subscription.cancel()
    return payload.text == "hello" && Target.pc == "pc" && Target.all == "*" && !client.isConnected
}
EOF

  cat > "$SWIFT_CONSUMER/Sources/NoOpConsumerApp/NoOpApp.swift" <<'EOF'
import ConnektClientNoOp

public func verifyNoOpApi() -> Bool {
    let payload = Payload.of("noop")
    var config = ConnektConfig()
    config.transports = [.usb]
    guard ConnektClient(config: config).connection.active == nil else { return false }
    let ch = ConnektClient.channel("demo")
    let options = FileSendOptions(meta: ["purpose": "test"])
    let subscription = ch.onFile { file in
        guard file.meta == options.meta else { return await file.reject() }
        _ = try await file.save(maxBytes: 1024)
    }
    subscription.cancel()
    return payload.text == "noop" && !ch.post("ignored") && !ConnektClient.isConnected
}
EOF

  cat > "$SWIFT_CONSUMER/Tests/ConsumerTests/ConsumerTests.swift" <<'EOF'
import XCTest
@testable import ConsumerApp
@testable import NoOpConsumerApp

final class ConsumerTests: XCTestCase {
    func testBothProductsCompileAndRun() {
        XCTAssertTrue(verifyConnektApi())
        XCTAssertTrue(verifyNoOpApi())
    }
}
EOF

  swift test --package-path "$ROOT_DIR"
  swift test --package-path "$SWIFT_CONSUMER"

  if ! find "$SWIFT_CONSUMER/.build" -name "PrivacyInfo.xcprivacy" | grep -q "PrivacyInfo.xcprivacy"; then
    echo "ERROR: PrivacyInfo.xcprivacy missing from built SwiftPM Connekt bundle" >&2
    exit 1
  fi
  echo "OK: External SwiftPM consumer built & tested ConnektClient + ConnektClientNoOp with PrivacyInfo.xcprivacy."
else
  echo "WARN: swift toolchain not available; skipped external SwiftPM consumer verification."
fi

# ------------------------------------------------------------------
# [5/6] npm: Pack for this host and install only the SDK from a temporary registry
# ------------------------------------------------------------------
echo ""
echo "==> [5/6] Packing @connekt/hub, @connekt/client and the local Headless Hub..."
python3 tools/release/npm_packages.py pack "$STAGE_DIR/npm" --headless "$HEADLESS_BIN"
# Point at an installed TypeScript toolchain to also compile both external consumers.
npm_verify=(python3 tools/release/verify-npm.py "$STAGE_DIR/npm" --full-hub "$FULL_BIN")
if [[ -n "${CONNEKT_TYPE_TOOLS:-}" ]]; then
  npm_verify+=(--type-tools "$CONNEKT_TYPE_TOOLS")
fi
"${npm_verify[@]}"

# ------------------------------------------------------------------
# [6/6] Python: Build platform wheel + clean venv install & E2E smoke test
# ------------------------------------------------------------------
echo ""
echo "==> [6/6] Building Python platform wheel and verifying clean venv consumer..."

python3 "$ROOT_DIR/tools/release/build-python.py" "$STAGE_DIR/python" --headless "$HEADLESS_BIN"

WHEELS=("$STAGE_DIR/python/connekt_hub-${VERSION}-py3-none-"*.whl)
[[ ${#WHEELS[@]} -eq 1 && -f "${WHEELS[0]}" ]]
PY_WHL="${WHEELS[0]}"

python3 - "$PY_WHL" <<'PY'
import sys, zipfile

with zipfile.ZipFile(sys.argv[1]) as zf:
    names = zf.namelist()

assert not any(n.startswith("tests/") for n in names), f"Wheel must not contain tests/: {names}"
for req in ("connekt_hub/__init__.py", "connekt_hub/hub.py", "connekt_hub/_process.py", "connekt_hub/_files.py", "connekt_hub/bin/connekt-hub-headless"):
    assert req in names, f"Wheel missing {req}: {names}"
assert any(n.endswith(".dist-info/METADATA") for n in names)
assert any(n.endswith(".dist-info/LICENSE") for n in names)
print(f"OK: Python wheel contains {len(names)} clean files (0 test files).")
PY

PY_VENV="$TMP_VERIFY_DIR/py-venv"
python3 -m venv "$PY_VENV"
"$PY_VENV/bin/pip" install --quiet --no-index --no-deps "$PY_WHL"

PATH="" "$PY_VENV/bin/python" -I "$ROOT_DIR/tools/release/verify-python.py" "$VERSION"

# ------------------------------------------------------------------
# Generate SHA256SUMS.txt & MANIFEST.json
# ------------------------------------------------------------------
echo ""
echo "==> Generating SHA256SUMS.txt and MANIFEST.json..."

python3 - "$STAGE_DIR" "$VERSION" <<'PY'
import hashlib, json, pathlib, sys

stage = pathlib.Path(sys.argv[1])
ver = sys.argv[2]

files = sorted(
    p for p in stage.rglob("*")
    if p.is_file() and p.name not in {"SHA256SUMS.txt", "MANIFEST.json"}
)

checksums = []
entries = []
for f in files:
    rel = f.relative_to(stage).as_posix()
    if rel.startswith(f"ios/Connekt-{ver}/"):
        continue
    h = hashlib.sha256(f.read_bytes()).hexdigest()
    checksums.append(f"{h}  {rel}")
    entries.append({"path": rel, "bytes": f.stat().st_size, "sha256": h})

(stage / "SHA256SUMS.txt").write_text("\n".join(checksums) + "\n", encoding="utf-8")
(stage / "MANIFEST.json").write_text(
    json.dumps({"version": ver, "artifacts": entries}, indent=2) + "\n",
    encoding="utf-8",
)

print("")
print("==================================================================")
print(f"  LOCAL RELEASE v{ver} COMPLETE & VERIFIED")
print("==================================================================")
for item in entries:
    size_kb = item["bytes"] / 1024
    print(f"  {item['path']:56s} {size_kb:8.1f} KiB")
print("==================================================================")
PY
