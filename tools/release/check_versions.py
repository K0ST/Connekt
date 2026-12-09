"""Check the SDKs, demos and website against VERSION in local builds and CI."""

import plistlib
import re
import sys

from npm_packages import ROOT, VERSION, check_versions

checks = [
    ("server/Cargo.toml", r'^version\s*=\s*"([^"]+)"'),
    ("examples/web-demo/Cargo.toml", r'^version\s*=\s*"([^"]+)"'),
    ("tools/check/paired-ios-hub/Cargo.toml", r'^version\s*=\s*"([^"]+)"'),
    ("clients/android/gradle.properties", r'^CONNEKT_VERSION\s*=\s*([^\s]+)'),
    ("clients/python/pyproject.toml", r'^version\s*=\s*"([^"]+)"'),
    ("clients/python/connekt_hub/__init__.py", r'^__version__\s*=\s*"([^"]+)"'),
    ("clients/ios/Sources/Connekt/Internal/Frame.swift", r'static let sdkVersion:\s*String\s*=\s*"([^"]+)"'),
    ("clients/android/connekt-sdk/src/main/java/dev/mobra/connekt/protocol/Messages.kt", r'val sdkVersion:\s*String\s*=\s*"([^"]+)"'),
    ("clients/js/src/client.ts", r'^const SDK_VERSION\s*=\s*"([^"]+)"'),
    ("docs/.vitepress/sdks.ts", r"^export const version = '([^']+)'"),
    ("docs/api.md", r'^## Packages \(`v([^`]+)`\)'),
    ("docs/control-api.md", r'"(?:sdk_)?version": "([^"]+)"'),
    ("docs/protocol.md", r'"(?:hub|sdk)_version": "([^"]+)"'),
    ("examples/android-demo/demo-app/build.gradle.kts", r'versionName\s*=\s*"([^"]+)"'),
    ("examples/ios-demo/ConnektDemo.xcodeproj/project.pbxproj", r'MARKETING_VERSION = ([^;]+);'),
]


def check_version(path, versions):
    if not versions or set(versions) != {VERSION}:
        raise SystemExit(f"{path}: expected {VERSION}, found {sorted(set(versions)) or 'no version'}")


check_versions()
for path, pattern in checks:
    check_version(path, re.findall(pattern, (ROOT / path).read_text(), re.MULTILINE))

info = "examples/ios-demo/ConnektDemo/Info.plist"
check_version(info, [plistlib.loads((ROOT / info).read_bytes())["CFBundleShortVersionString"]])

# Installation instructions must stay aligned when VERSION changes.
for path in ("clients/android/README.md", "docs/sdks/android.md", "docs/guide/no-op.md"):
    text = (ROOT / path).read_text()
    for name in ("connekt-client", "connekt-client-no-op"):
        check_version(path, re.findall(rf'dev\.mobra:{name}:([\d.]+)', text))
check_version("docs/sdks/ios.md", re.findall(
    r'Connekt\.git", from: "([^"]+)"', (ROOT / "docs/sdks/ios.md").read_text()
))
check_version("clients/ios/README.md", re.findall(
    r'(?:Connekt\.git", from: "|version `)([\d.]+)', (ROOT / "clients/ios/README.md").read_text()
))

# Keep app-specific demo code and test-only hooks out of SDK sources.
sdk_paths = [
    "server/connekt-core/src",
    "server/connekt-hub/src",
    "server/connekt-hub/Cargo.toml",
    "clients/android/connection-api/src",
    "clients/android/file-api/src",
    "clients/android/connekt-sdk/src/main",
    "clients/android/connekt-sdk-no-op/src/main",
    "clients/ios/Sources",
    "clients/js/src",
    "clients/python/connekt_hub",
]
forbidden = re.compile(
    r"\b(ember_arena|neon_pong|file_drop|video_stream|scene_sync|theme_sync|ADBF|demo\.appa|demo\.appb)\b"
    r"|examples/web-demo|web-ui|web_ui|/demo/|ForTest|ForTesting"
)
violations = []
exts = {".rs", ".kt", ".swift", ".ts", ".py", ".xml", ".pro", ".toml"}
for rel in sdk_paths:
    base = ROOT / rel
    files = [base] if base.is_file() else [f for f in base.rglob("*") if f.is_file()]
    for f in files:
        if f.suffix in exts:
            for lineno, line in enumerate(f.read_text(errors="replace").splitlines(), 1):
                if forbidden.search(line):
                    violations.append(f"{f.relative_to(ROOT)}:{lineno}: {line.strip()[:80]}")

if (ROOT / "server/connekt-core/examples").exists():
    violations.append("server/connekt-core/examples: directory must not exist inside SDK crate")

if violations:
    print("SDK PURITY VIOLATION:\n" + "\n".join(violations), file=sys.stderr)
    sys.exit(1)

print(f"OK: SDK, Demo and documentation versions match v{VERSION}. No Demo references in SDK code.")
