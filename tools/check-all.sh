#!/usr/bin/env bash
set -euo pipefail

[ -d /opt/homebrew/bin ] && export PATH="/opt/homebrew/bin:$PATH"
[ -d "$HOME/.cargo/bin" ] && export PATH="$HOME/.cargo/bin:$PATH"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "==> [1/7] Checking pure-ASCII source files and Web Debugger JS syntax..."
python3 - <<'PY'
import pathlib, re, subprocess, sys, tempfile

html = pathlib.Path("pc/connekt-daemon/src/web/index.html").read_text()
m = re.search(r"<script>([\s\S]*?)</script>", html)
assert m, "missing inline <script> block in index.html"
with tempfile.NamedTemporaryFile(suffix=".js", mode="w", delete=True) as tf:
    tf.write(m.group(1))
    tf.flush()
    res = subprocess.run(["node", "--check", tf.name], capture_output=True, text=True)
    if res.returncode != 0:
        print("Web JS syntax error:\n" + res.stderr, file=sys.stderr)
        sys.exit(1)

mobile_html = pathlib.Path("pc/connekt-daemon/src/web/mobile.html").read_text()
mm = re.search(r'<script type="module">([\s\S]*?)</script>', mobile_html)
assert mm, "missing inline module <script> block in mobile.html"
with tempfile.NamedTemporaryFile(suffix=".mjs", mode="w", delete=True) as tf:
    tf.write(mm.group(1))
    tf.flush()
    res = subprocess.run(["node", "--check", tf.name], capture_output=True, text=True)
    if res.returncode != 0:
        print("Mobile H5 JS syntax error:\n" + res.stderr, file=sys.stderr)
        sys.exit(1)

for jsf in ("pc/connekt-daemon/src/web/connekt-peer.js", "pc/connekt-daemon/src/web/demo-renderers.js"):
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

echo "==> [2/7] Running Rust workspace unit & integration tests (full + headless daemon)..."
cargo test --manifest-path pc/Cargo.toml --workspace
cargo test --manifest-path pc/Cargo.toml -p connekt-daemon --no-default-features

echo "==> [3/7] Building connekt-daemon binary and compiling @connekt/client dist..."
cargo build --manifest-path pc/Cargo.toml -p connekt-daemon
node tools/build-js-sdks.mjs

echo "==> [4/7] Running TypeScript SDK (Control & Peer) tests..."
(cd clients/ts && node --experimental-strip-types --test test/client.test.ts test/peer.test.ts)

echo "==> [5/7] Running Python SDK Sidecar integration tests..."
(cd clients/python && PYTHONPATH=. python3 -m unittest discover -s tests -v)

echo "==> [6/7] Running Android SDK unit tests, no-op compile, and Demo APK builds..."
./android/gradlew -p android \
  :connekt-sdk:testDebugUnitTest \
  :connekt-sdk-no-op:compileReleaseKotlin \
  :demo-app:assembleAppADebug \
  :demo-app:assembleAppBDebug \
  :demo-app:assembleAppARelease \
  --no-daemon

if command -v swift >/dev/null 2>&1; then
  echo "==> [7/7] Running iOS Swift Package (Connekt & ConnektNoOp) contract tests..."
  swift test --package-path ios
else
  echo "==> [7/7] Skipping iOS Swift Package tests (swift toolchain not installed)."
fi

echo "ALL CHECKS PASSED."
