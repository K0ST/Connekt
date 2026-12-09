#!/usr/bin/env bash
set -euo pipefail
unset PYTHONOPTIMIZE  # The verification scripts use Python assertions.

[ -d /opt/homebrew/bin ] && export PATH="/opt/homebrew/bin:$PATH"
[ -d "$HOME/.cargo/bin" ] && export PATH="$HOME/.cargo/bin:$PATH"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT_DIR"

echo "==> [1/7] Building the browser SDK and checking source files and Web Demo syntax..."
node tools/release/build-js.mjs
python3 -B tools/release/check_versions.py
python3 -B tools/release/test_npm_packages.py
python3 -B tools/release/test_release.py
node tools/check/sync-demo-api.mjs
if [[ "${GITHUB_ACTIONS:-}" == "true" ]]; then
  git ls-files --error-unmatch -- server/connekt-hub/assets/connekt-client.js
  git diff --exit-code -- server/connekt-hub/assets/connekt-client.js
fi
python3 - <<'PY'
import pathlib, re, subprocess, sys, tempfile

html = pathlib.Path("examples/web-demo/index.html").read_text()
m = re.search(r"<script>([\s\S]*?)</script>", html)
assert m, "missing inline <script> block in examples/web-demo/index.html"
with tempfile.NamedTemporaryFile(suffix=".js", mode="w", delete=True) as tf:
    tf.write(m.group(1))
    tf.flush()
    res = subprocess.run(["node", "--check", tf.name], capture_output=True, text=True)
    if res.returncode != 0:
        print("Web JS syntax error:\n" + res.stderr, file=sys.stderr)
        sys.exit(1)

mobile_html = pathlib.Path("examples/web-demo/mobile.html").read_text()
mm = re.search(r'<script type="module">([\s\S]*?)</script>', mobile_html)
assert mm, "missing inline module <script> block in examples/web-demo/mobile.html"
with tempfile.NamedTemporaryFile(suffix=".mjs", mode="w", delete=True) as tf:
    tf.write(mm.group(1))
    tf.flush()
    res = subprocess.run(["node", "--check", tf.name], capture_output=True, text=True)
    if res.returncode != 0:
        print("Mobile H5 JS syntax error:\n" + res.stderr, file=sys.stderr)
        sys.exit(1)

for jsf in ("server/connekt-hub/assets/connekt-client.js", "examples/web-demo/demo-renderers.js"):
    res = subprocess.run(["node", "--check", jsf], capture_output=True, text=True)
    if res.returncode != 0:
        print(f"{jsf} syntax error:\n" + res.stderr, file=sys.stderr)
        sys.exit(1)

exts = {".rs", ".kt", ".kts", ".ts", ".py", ".swift"}
bad = []
for f in pathlib.Path(".").rglob("*"):
    if f.suffix in exts and not any(x in f.parts for x in ("target", "build", ".build", ".swiftpm", "node_modules", "dist", ".git")):
        for i, line in enumerate(f.read_text(errors="replace").splitlines(), 1):
            if any(ord(c) > 127 for c in line):
                bad.append(f"{f}:{i}: {line[:80]}")
if bad:
    print("Non-ASCII lines found:\n" + "\n".join(bad[:20]), file=sys.stderr)
    sys.exit(1)
print("OK: Web JS syntax valid, 0 non-ASCII lines.")
PY

echo "==> [2/7] Running Rust server workspace tests..."
cargo test --manifest-path server/Cargo.toml --workspace

echo "==> [3/7] Building connekt-hub binary for client tests..."
cargo build --manifest-path server/Cargo.toml -p connekt-runtime
# macOS may spend longer than the SDK timeout inspecting a freshly linked
# debug executable. Check the binary separately before timing SDK startups.
if [ "$(uname -s)" = "Darwin" ]; then
  server/target/debug/connekt-hub --version
fi

echo "==> [4/7] Running JS/TS SDK (Hub, Client, Protocol, Streams & Security) and Web Demo tests..."
(cd clients/js && npm test)
node --experimental-strip-types --test examples/web-demo/test/*.test.ts
node --experimental-vm-modules tools/check/check-runner-imports.mjs
node --test tools/check/test_device_lab.mjs

echo "==> [5/7] Running Python SDK and Android device discovery tests..."
python3 -B tools/check/test_e2e_device.py -v
(cd clients/python && PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=. python3 -m unittest discover -s tests -v)

echo "==> [6/7] Running Android SDK unit tests, Lint (API 21 check), No-Op parity/lint/compile, and standalone Demo APKs..."
./clients/android/gradlew -p clients/android \
  :connekt-sdk:testDebugUnitTest \
  :connekt-sdk:lintDebug \
  :connekt-sdk-no-op:testDebugUnitTest \
  :connekt-sdk-no-op:lintDebug \
  :connekt-sdk-no-op:compileReleaseKotlin \
  --no-daemon
./examples/android-demo/gradlew -p examples/android-demo \
  :demo-app:testAppADebugUnitTest \
  :demo-app:testAppBDebugUnitTest \
  :demo-app:lintAppADebug \
  :demo-app:lintAppBDebug \
  :file-lab:assembleDebug \
  :demo-app:assembleAppADebug \
  :demo-app:assembleAppBDebug \
  :demo-app:assembleAppARelease \
  :demo-app:assembleAppBRelease \
  --no-daemon

if [ "$(uname -s)" = "Darwin" ] && command -v swift >/dev/null 2>&1; then
  echo "==> [7/7] Running iOS Swift Package (ConnektClient & ConnektClientNoOp) tests..."
  swift test --package-path "$ROOT_DIR"
  swift test --package-path clients/ios
  python3 tools/check/paired-ios.py --loopback
else
  echo "==> [7/7] Skipping Apple Swift Package tests (requires macOS / Network.framework)."
fi

echo "ALL CHECKS PASSED."
