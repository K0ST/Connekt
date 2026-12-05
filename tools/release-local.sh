#!/usr/bin/env bash
# Connekt Local Release & Consumer Verification Pipeline
#
# Builds, packages, publishes LOCALLY (never pushes to remote registries), and verifies
# every SDK artifact from an isolated clean consumer outside this repository:
#   1. Version consistency & SDK purity gate (zero Demo contamination)
#   2. Rust: connekt-core .crate + connekt-daemon (full & headless) release binaries
#   3. Android: MavenLocal (~/.m2) + local Maven staging (.aar, -sources.jar, .pom)
#   4. iOS: Standalone SwiftPM package + external Swift consumer test + PrivacyInfo check
#   5. npm: @connekt/client .tgz tarball + clean external npm install + E2E smoke test
#   6. Python: connekt .whl + .tar.gz + clean external venv install + E2E smoke test

set -euo pipefail

[ -d /opt/homebrew/bin ] && export PATH="/opt/homebrew/bin:$PATH"
[ -d "$HOME/.cargo/bin" ] && export PATH="$HOME/.cargo/bin:$PATH"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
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
python3 - "$ROOT_DIR" "$VERSION" <<'PY'
import json, pathlib, re, sys

root = pathlib.Path(sys.argv[1])
expected = sys.argv[2]

checks = [
    ("pc/Cargo.toml", r'^version\s*=\s*"([^"]+)"'),
    ("android/gradle.properties", r'^CONNEKT_VERSION\s*=\s*([^\s]+)'),
    ("clients/python/pyproject.toml", r'^version\s*=\s*"([^"]+)"'),
    ("clients/python/connekt/__init__.py", r'^__version__\s*=\s*"([^"]+)"'),
]

for rel, pat in checks:
    text = (root / rel).read_text(encoding="utf-8")
    m = re.search(pat, text, re.MULTILINE)
    assert m, f"Could not find version in {rel}"
    actual = m.group(1)
    assert actual == expected, f"Version mismatch in {rel}: {actual} != {expected}"

pkg = json.loads((root / "clients/ts/package.json").read_text(encoding="utf-8"))
assert pkg["version"] == expected, f"Version mismatch in clients/ts/package.json: {pkg['version']} != {expected}"

# Purity gate: core SDK production source trees must have ZERO Demo contamination.
sdk_dirs = [
    "pc/connekt-core/src",
    "android/connekt-sdk/src/main",
    "android/connekt-sdk-no-op/src/main",
    "ios/Sources",
    "clients/ts/src",
    "clients/python/connekt",
]
forbidden = re.compile(
    r"\b(ember_arena|neon_pong|file_drop|video_stream|scene_sync|theme_sync|ADBF|demo\.appa|demo\.appb)\b"
)
violations = []
for rel in sdk_dirs:
    base = root / rel
    for f in base.rglob("*"):
        if f.is_file() and f.suffix in {".rs", ".kt", ".swift", ".ts", ".py", ".xml", ".pro"}:
            for lineno, line in enumerate(f.read_text(errors="replace").splitlines(), 1):
                if forbidden.search(line):
                    violations.append(f"{f.relative_to(root)}:{lineno}: {line.strip()[:80]}")

if violations:
    print("SDK PURITY VIOLATION:\n" + "\n".join(violations), file=sys.stderr)
    sys.exit(1)

print(f"OK: All 5 manifests match v{expected}; 0 Demo references in 6 core SDK trees.")
PY

# ------------------------------------------------------------------
# [2/6] Rust: connekt-core .crate + connekt-daemon full & headless release binaries
# ------------------------------------------------------------------
echo ""
echo "==> [2/6] Packaging Rust connekt-core crate and building full + headless release binaries..."

# Refresh embedded browser peer SDK before building daemon binaries
node "$ROOT_DIR/tools/build-js-sdks.mjs"

cargo package --manifest-path "$ROOT_DIR/pc/Cargo.toml" -p connekt-core --allow-dirty --no-verify
CRATE_FILE="$ROOT_DIR/pc/target/package/connekt-core-${VERSION}.crate"
test -f "$CRATE_FILE"
cp "$CRATE_FILE" "$STAGE_DIR/rust/"

# Verify the packaged crate contains zero demo example harnesses
if tar -tzf "$STAGE_DIR/rust/connekt-core-${VERSION}.crate" | grep -q "examples/"; then
  echo "ERROR: connekt-core.crate unexpectedly contains examples/" >&2
  exit 1
fi

# Build full release binary (with web-ui)
cargo build --manifest-path "$ROOT_DIR/pc/Cargo.toml" -p connekt-daemon --release
FULL_BIN="$STAGE_DIR/rust/connekt-daemon-${HOST_OS}-${HOST_ARCH}"
cp "$ROOT_DIR/pc/target/release/connekt-daemon" "$FULL_BIN"

# Build headless pure Sidecar release binary (--no-default-features)
cargo build --manifest-path "$ROOT_DIR/pc/Cargo.toml" -p connekt-daemon --release --no-default-features
HEADLESS_BIN="$STAGE_DIR/rust/connekt-daemon-headless-${HOST_OS}-${HOST_ARCH}"
cp "$ROOT_DIR/pc/target/release/connekt-daemon" "$HEADLESS_BIN"

# Rebuild full release binary last so pc/target/release/connekt-daemon stays full-featured
cargo build --manifest-path "$ROOT_DIR/pc/Cargo.toml" -p connekt-daemon --release >/dev/null

# Verify headless binary runtime behavior (no /, no /m, no /demo/renderers.js; yes /api/v1/health & /sdk/connekt-peer.js)
python3 - "$HEADLESS_BIN" "$VERSION" <<'PY'
import json, subprocess, sys, urllib.error, urllib.request

bin_path, expected_ver = sys.argv[1], sys.argv[2]
proc = subprocess.Popen(
    [
        bin_path,
        "--listen", "127.0.0.1:0",
        "--ready-json",
        "--no-adb",
        "--no-usbmux",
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
    assert ready["web_ui"] is False, f"expected web_ui=False in headless binary, got {ready}"
    base = ready["http_url"]

    with urllib.request.urlopen(f"{base}/api/v1/health", timeout=3) as resp:
        assert resp.status == 200
        health = json.loads(resp.read().decode("utf-8"))
        assert health["status"] == "ok"
        assert health["web_ui"] is False
        assert health["version"] == expected_ver

    with urllib.request.urlopen(f"{base}/sdk/connekt-peer.js", timeout=3) as resp:
        assert resp.status == 200
        js = resp.read().decode("utf-8")
        assert "ConnektPeer" in js

    for blocked in ("/", "/m", "/demo/renderers.js", "/sdk/connekt-renderers.js"):
        try:
            urllib.request.urlopen(f"{base}{blocked}", timeout=3)
            raise AssertionError(f"Expected 404 for {blocked} on headless daemon")
        except urllib.error.HTTPError as e:
            assert e.code == 404, f"Expected 404 for {blocked}, got {e.code}"
finally:
    proc.terminate()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()

print("OK: Headless release binary verified (health=ok, web_ui=false, /sdk/connekt-peer.js=200, demo routes=404).")
PY

# ------------------------------------------------------------------
# [3/6] Android: Publish to MavenLocal (~/.m2) & local staging repo + verify AAR/POM
# ------------------------------------------------------------------
echo ""
echo "==> [3/6] Publishing Android SDKs to MavenLocal & local staging repo and verifying AAR/POM..."

"$ROOT_DIR/android/gradlew" -p "$ROOT_DIR/android" \
  :connekt-sdk:publishToMavenLocal \
  :connekt-sdk-no-op:publishToMavenLocal \
  :connekt-sdk:publishReleasePublicationToLocalStagingRepository \
  :connekt-sdk-no-op:publishReleasePublicationToLocalStagingRepository \
  "-PCONNEKT_VERSION=$VERSION" \
  "-PconnektStagingDir=$STAGE_DIR/maven" \
  --no-daemon

python3 - "$HOME/.m2/repository" "$STAGE_DIR/maven" "$VERSION" <<'PY'
import pathlib, sys, xml.etree.ElementTree as ET, zipfile

m2 = pathlib.Path(sys.argv[1])
staged = pathlib.Path(sys.argv[2])
ver = sys.argv[3]

for repo_name, repo in (("mavenLocal", m2), ("localStaging", staged)):
    for artifact in ("connekt-sdk", "connekt-sdk-no-op"):
        base = repo / "com" / "connekt" / artifact / ver
        aar = base / f"{artifact}-{ver}.aar"
        src_jar = base / f"{artifact}-{ver}-sources.jar"
        pom = base / f"{artifact}-{ver}.pom"
        for f in (aar, src_jar, pom):
            assert f.is_file() and f.stat().st_size > 0, f"Missing {f} in {repo_name}"

        # Validate POM metadata
        tree = ET.parse(pom)
        root = tree.getroot()
        ns = {"m": "http://maven.apache.org/POM/4.0.0"}
        assert root.findtext("m:groupId", namespaces=ns) == "com.connekt"
        assert root.findtext("m:artifactId", namespaces=ns) == artifact
        assert root.findtext("m:version", namespaces=ns) == ver
        assert root.findtext("m:licenses/m:license/m:name", namespaces=ns) == "MIT License"
        assert root.findtext("m:scm/m:url", namespaces=ns)
        deps = [d.findtext("m:artifactId", namespaces=ns) for d in root.findall("m:dependencies/m:dependency", namespaces=ns)]
        assert "demo-app" not in deps
        if artifact == "connekt-sdk-no-op":
            assert "kotlinx-coroutines-android" not in deps, f"no-op should not pull coroutines-android: {deps}"

        # Validate AAR archive contents
        with zipfile.ZipFile(aar) as zf:
            names = set(zf.namelist())
            assert "classes.jar" in names, f"{artifact} AAR missing classes.jar"
            assert "AndroidManifest.xml" in names, f"{artifact} AAR missing AndroidManifest.xml"
            assert "proguard.txt" in names, f"{artifact} AAR missing proguard.txt"
            manifest = zf.read("AndroidManifest.xml").decode("utf-8", errors="replace")
            if artifact == "connekt-sdk":
                assert "ConnektInitProvider" in manifest
            else:
                assert "ConnektInitProvider" not in manifest
                assert "uses-permission" not in manifest

print(f"OK: Verified com.connekt:connekt-sdk & connekt-sdk-no-op v{ver} in ~/.m2 and local staging.")
PY

# ------------------------------------------------------------------
# [4/6] iOS: Stage clean SwiftPM package & verify via external Swift consumer
# ------------------------------------------------------------------
echo ""
echo "==> [4/6] Staging standalone iOS SwiftPM package and verifying external Swift consumer..."

IOS_STAGE_PKG="$STAGE_DIR/ios/Connekt-${VERSION}"
mkdir -p "$IOS_STAGE_PKG"
cp "$ROOT_DIR/ios/Package.swift" "$ROOT_DIR/ios/LICENSE" "$IOS_STAGE_PKG/"
cp -R "$ROOT_DIR/ios/Sources" "$ROOT_DIR/ios/Tests" "$IOS_STAGE_PKG/"
tar -czf "$STAGE_DIR/ios/Connekt-${VERSION}.tar.gz" -C "$STAGE_DIR/ios" "Connekt-${VERSION}"

if command -v swift >/dev/null 2>&1; then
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
            dependencies: [.product(name: "Connekt", package: "Connekt-${VERSION}")]
        ),
        .target(
            name: "NoOpConsumerApp",
            dependencies: [.product(name: "ConnektNoOp", package: "Connekt-${VERSION}")]
        ),
        .testTarget(
            name: "ConsumerTests",
            dependencies: ["ConsumerApp", "NoOpConsumerApp"]
        ),
    ]
)
EOF

  cat > "$SWIFT_CONSUMER/Sources/ConsumerApp/App.swift" <<'EOF'
import Connekt

public func verifyConnektApi() -> Bool {
    let payload = Payload.of("hello")
    let client = ConnektClient(config: ConnektConfig())
    return payload.text == "hello" && Target.pc == "pc" && Target.all == "*" && !client.isConnected
}
EOF

  cat > "$SWIFT_CONSUMER/Sources/NoOpConsumerApp/NoOpApp.swift" <<'EOF'
import ConnektNoOp

public func verifyNoOpApi() -> Bool {
    let payload = Payload.of("noop")
    let ch = Connekt.channel("demo")
    return payload.text == "noop" && !ch.post("ignored") && !Connekt.isConnected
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

  swift test --package-path "$SWIFT_CONSUMER"

  # Verify PrivacyInfo.xcprivacy was bundled into the built Connekt resource bundle
  if ! find "$SWIFT_CONSUMER/.build" -name "PrivacyInfo.xcprivacy" | grep -q "PrivacyInfo.xcprivacy"; then
    echo "ERROR: PrivacyInfo.xcprivacy missing from built SwiftPM Connekt bundle" >&2
    exit 1
  fi
  echo "OK: External SwiftPM consumer built & tested Connekt + ConnektNoOp with PrivacyInfo.xcprivacy."
else
  echo "WARN: swift toolchain not available; skipped external SwiftPM consumer verification."
fi

# ------------------------------------------------------------------
# [5/6] npm: Pack @connekt/client .tgz + verify tarball + clean external install & E2E
# ------------------------------------------------------------------
echo ""
echo "==> [5/6] Packing @connekt/client tarball and verifying clean external npm consumer..."

NPM_TGZ_NAME="$(cd "$ROOT_DIR/clients/ts" && npm pack --silent --pack-destination "$STAGE_DIR/npm" | tail -n 1)"
NPM_TGZ="$STAGE_DIR/npm/$NPM_TGZ_NAME"
test -f "$NPM_TGZ"

# Verify tarball contents: only dist/, package.json, README.md, LICENSE (zero src/ or test/)
python3 - "$NPM_TGZ" <<'PY'
import sys, tarfile

tgz = sys.argv[1]
with tarfile.open(tgz, "r:gz") as tf:
    names = sorted(tf.getnames())

for forbidden in ("package/src/", "package/test/", "package/types/"):
    bad = [n for n in names if n.startswith(forbidden)]
    assert not bad, f"npm tarball must not contain {forbidden}: {bad}"

required = [
    "package/package.json",
    "package/README.md",
    "package/LICENSE",
    "package/dist/index.js",
    "package/dist/index.d.ts",
    "package/dist/peer.js",
    "package/dist/peer.d.ts",
    "package/dist/protocol.js",
    "package/dist/protocol.d.ts",
    "package/dist/sidecar.js",
    "package/dist/sidecar.d.ts",
]
for req in required:
    assert req in names, f"npm tarball missing {req}; found: {names}"

print(f"OK: npm tarball {tgz.split('/')[-1]} contains {len(names)} clean files (0 src/test files).")
PY

# Install into a brand-new external consumer directory and run real E2E test against headless binary
NPM_CONSUMER="$TMP_VERIFY_DIR/npm-consumer"
mkdir -p "$NPM_CONSUMER"
cat > "$NPM_CONSUMER/package.json" <<'EOF'
{
  "name": "connekt-npm-consumer-verify",
  "private": true,
  "type": "module"
}
EOF

(cd "$NPM_CONSUMER" && npm install --silent --offline --no-audit --no-fund "$NPM_TGZ")

cat > "$NPM_CONSUMER/verify.mjs" <<'EOF'
import assert from "node:assert/strict";
import { ConnektClient, Payload as ClientPayload, Target } from "@connekt/client";
import { ConnektPeer, Payload as PeerPayload } from "@connekt/client/peer";
import { FrameType, encodeFrame, decodeFrame, makeFrame } from "@connekt/client/protocol";
import { spawnDaemon } from "@connekt/client/sidecar";

const headlessBin = process.env.CONNEKT_HEADLESS_BIN;
assert.ok(headlessBin, "CONNEKT_HEADLESS_BIN must be set");

// Shared value class identity across subpaths
assert.strictEqual(ClientPayload, PeerPayload);
assert.strictEqual(Target.PC, "pc");
assert.strictEqual(Target.ALL, "*");

// Protocol roundtrip
const f = makeFrame({ frameType: FrameType.DATA, headerObj: { ch: "ping" }, payload: new Uint8Array([7, 8]) });
assert.deepEqual(Array.from(decodeFrame(encodeFrame(f)).payload), [7, 8]);

// Real Sidecar + Browser/H5 Peer E2E roundtrip against the packaged headless release binary
const managed = await spawnDaemon({
  binaryPath: headlessBin,
  noAdb: true,
  noUsbmux: true,
  noUdpDiscovery: true,
  noBonjour: true,
});
const peer = new ConnektPeer({ appName: "VerifyPeer", persistIdentity: false, autoReconnect: false });
try {
  const health = await managed.client.health();
  assert.strictEqual(health.status, "ok");
  assert.strictEqual(health.web_ui, false);

  managed.client.channel("echo").onRequest((req) => `verified:${req.text}`);
  await peer.connect(managed.ready.device_ws_url);
  const resp = await peer.channel("echo").request("hello-npm-pkg");
  assert.strictEqual(resp.text, "verified:hello-npm-pkg");

  // Also test direct ConnektClient.connect()
  const c2 = await ConnektClient.connect({ baseUrl: managed.ready.http_url });
  try {
    assert.strictEqual(c2.peers.length, 1);
  } finally {
    c2.close();
  }
} finally {
  peer.disconnect();
  await managed.stop();
}
console.log("OK: Installed @connekt/client passed all 4 subpath imports and real headless E2E RPC.");
EOF

CONNEKT_HEADLESS_BIN="$HEADLESS_BIN" node "$NPM_CONSUMER/verify.mjs"

# ------------------------------------------------------------------
# [6/6] Python: Build .whl + .tar.gz + clean venv install & E2E smoke test
# ------------------------------------------------------------------
echo ""
echo "==> [6/6] Building Python wheel & sdist and verifying clean venv consumer..."

python3 "$ROOT_DIR/tools/build-python-dist.py" "$STAGE_DIR/python"

PY_WHL="$STAGE_DIR/python/connekt-${VERSION}-py3-none-any.whl"
PY_SDIST="$STAGE_DIR/python/connekt-${VERSION}.tar.gz"
test -f "$PY_WHL"
test -f "$PY_SDIST"

# Inspect wheel contents (must contain connekt/ and metadata, zero tests/)
python3 - "$PY_WHL" <<'PY'
import sys, zipfile

with zipfile.ZipFile(sys.argv[1]) as zf:
    names = zf.namelist()

assert not any(n.startswith("tests/") for n in names), f"Wheel must not contain tests/: {names}"
for req in ("connekt/__init__.py", "connekt/client.py", "connekt/sidecar.py"):
    assert req in names, f"Wheel missing {req}: {names}"
assert any(n.endswith(".dist-info/METADATA") for n in names)
assert any(n.endswith(".dist-info/LICENSE") for n in names)
print(f"OK: Python wheel contains {len(names)} clean files (0 test files).")
PY

# Install into a clean venv and run real Sidecar smoke test against headless release binary
PY_VENV="$TMP_VERIFY_DIR/py-venv"
python3 -m venv "$PY_VENV"
"$PY_VENV/bin/pip" install --quiet --no-index --no-deps "$PY_WHL"

CONNEKT_HEADLESS_BIN="$HEADLESS_BIN" CONNEKT_EXPECTED_VERSION="$VERSION" "$PY_VENV/bin/python" - <<'PY'
import os
import connekt
from connekt import Payload, Target, spawn_daemon

expected_ver = os.environ["CONNEKT_EXPECTED_VERSION"]
assert connekt.__version__ == expected_ver, f"unexpected __version__: {connekt.__version__}"
assert Target.PC == "pc" and Target.ALL == "*"
assert Payload.of("ok").text == "ok"

with spawn_daemon(
    binary_path=os.environ["CONNEKT_HEADLESS_BIN"],
    no_adb=True,
    no_usbmux=True,
    no_udp_discovery=True,
    no_bonjour=True,
) as daemon:
    health = daemon.client.health()
    assert health["status"] == "ok"
    assert health["web_ui"] is False
    assert health["version"] == expected_ver

print("OK: Installed Python wheel passed clean venv import and real headless Sidecar smoke test.")
PY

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
    # Skip unpacked iOS directory files in top-level checksums (keep tarball checksum)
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
