#!/usr/bin/env bash
set -euo pipefail

[ -d /opt/homebrew/bin ] && export PATH="/opt/homebrew/bin:$PATH"
[ -d "$HOME/.cargo/bin" ] && export PATH="$HOME/.cargo/bin:$PATH"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "==> [1/6] Checking pure-ASCII source files and Web Debugger JS syntax..."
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

exts = {".rs", ".kt", ".kts", ".ts", ".py"}
bad = []
for f in pathlib.Path(".").rglob("*"):
    if f.suffix in exts and not any(x in f.parts for x in ("target", "build", "node_modules", ".git")):
        for i, line in enumerate(f.read_text(errors="replace").splitlines(), 1):
            if any(ord(c) > 127 for c in line):
                bad.append(f"{f}:{i}: {line[:80]}")
if bad:
    print("Non-ASCII lines found:\n" + "\n".join(bad[:20]), file=sys.stderr)
    sys.exit(1)
print("OK: Web JS syntax valid, 0 non-ASCII lines.")
PY

echo "==> [2/6] Running Rust workspace unit & integration tests..."
cargo test --manifest-path pc/Cargo.toml --workspace

echo "==> [3/6] Building connekt-daemon binary..."
cargo build --manifest-path pc/Cargo.toml -p connekt-daemon

echo "==> [4/6] Running TypeScript SDK Sidecar integration tests..."
(cd clients/ts && node --experimental-strip-types --test test/client.test.ts)

echo "==> [5/6] Running Python SDK Sidecar integration tests..."
(cd clients/python && PYTHONPATH=. python3 -m unittest discover -s tests -v)

echo "==> [6/6] Running Android SDK unit tests, no-op compile, and Demo APK builds..."
./android/gradlew -p android \
  :connekt-sdk:testDebugUnitTest \
  :connekt-sdk-no-op:compileReleaseKotlin \
  :demo-app:assembleAppADebug \
  :demo-app:assembleAppBDebug \
  :demo-app:assembleAppARelease \
  --no-daemon

echo "ALL CHECKS PASSED."
