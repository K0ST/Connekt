# Releasing Connekt SDKs

Connekt uses a single canonical version stored in [`VERSION`](https://github.com/K0ST/Connekt/blob/main/VERSION) across the Rust Hub and all client SDKs:

| Component | Path | Artifact / Package | Registry / Channel |
| :--- | :--- | :--- | :--- |
| Rust Core | `server/connekt-core` | `connekt-core` (`.crate`) | crates.io |
| PC Hub Server | `server/connekt-hub` | `connekt-hub` & `connekt-hub-headless` (macOS / Linux / Windows) | GitHub Releases |
| Android Client SDK | `clients/android` | `dev.mobra.connekt:connekt-sdk` & `dev.mobra.connekt:connekt-sdk-no-op` | Maven Central (`mobra.dev`) |
| iOS Client SDK | `Package.swift` (root) | `Connekt` & `ConnektNoOp` (SwiftPM + `PrivacyInfo.xcprivacy`) | GitHub Tag (`https://github.com/K0ST/Connekt`) & Swift Package Index |
| JS / TS Client SDK | `clients/js` | `@connekt/client` (`.`, `./peer`, `./protocol`, `./sidecar`) | npm |
| Python Client SDK | `clients/python` | `connekt` (`.whl` + `.tar.gz`) | PyPI (Trusted Publishing / OIDC) |
| Android Demo APKs | `examples/android-demo` | `connekt-demo-android-appA` & `appB` (`.apk`) | GitHub Releases |

## Local Release & Consumer Verification

Run the end-to-end local release pipeline (builds, packages, publishes locally to `~/.m2` and `dist/release/<VERSION>/`, and verifies every artifact from isolated clean consumers — **never pushes to remote registries**):

```bash
make release-local
```

What it verifies automatically:

1. **Version & Purity Gate**: Ensures all manifests (including `clients/js/connekt`) match `VERSION` and verifies 0 Demo references in all 6 core SDK source trees.
2. **Rust**: Packages `connekt-core-<ver>.crate`, builds both full and headless `connekt-hub` release binaries, and smoke-tests the headless binary (`/api/v1/health`, `/sdk/connekt-peer.js`, demo routes `404`).
3. **Android**: Publishes `dev.mobra.connekt:connekt-sdk` and `connekt-sdk-no-op` to `~/.m2` and `dist/release/<ver>/maven/` via `com.vanniktech.maven.publish`, verifying `.aar`, `-sources.jar`, `-javadoc.jar`, `.pom`, ProGuard rules, and manifests.
4. **iOS**: Runs `swift test` against root `Package.swift`, stages a clean standalone SwiftPM package, builds and tests an external Swift consumer importing both `Connekt` and `ConnektNoOp`, and verifies `PrivacyInfo.xcprivacy`.
5. **npm**: Packs both `@connekt/client` and the `connekt` convenience wrapper `.tgz`, installs them offline into a clean external project, and runs a real E2E RPC against the headless Hub binary.
6. **Python**: Builds `connekt-<ver>-py3-none-any.whl` and `.tar.gz`, installs into a fresh `venv`, and runs a live Sidecar smoke test.

## Automated Tag Release (`.github/workflows/release.yml`)

Pushing a tag matching `VERSION` triggers the full multi-platform release workflow:

```bash
git tag v0.1.0
git push origin v0.1.0
```

- **Always runs (zero extra secrets needed)**:
  - Cross-platform verification (`tools/check/check-all.sh`)
  - 4-target `connekt-hub` (full + headless) builds (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`)
  - Android Demo APKs (`appA` + `appB`) + `SHA256SUMS.txt` attached to a GitHub Release
  - iOS SwiftPM automatically resolves `https://github.com/K0ST/Connekt` at the new tag
- **Optional Registry Jobs (enabled individually via GitHub Repository Variables & Secrets)**:
  - **Maven Central**: Variable `ENABLE_MAVEN_CENTRAL=true` + Secrets `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD`, `SIGNING_IN_MEMORY_KEY`, `SIGNING_IN_MEMORY_KEY_PASSWORD`
  - **npm**: Variable `ENABLE_NPM_PUBLISH=true` + Secret `NPM_TOKEN` (publishes `@connekt/client`)
  - **PyPI**: Variable `ENABLE_PYPI_PUBLISH=true` + PyPI Trusted Publisher configured for `K0ST/Connekt` / `.github/workflows/release.yml` (no token required)
  - **crates.io**: Variable `ENABLE_CRATES_PUBLISH=true` + Secret `CARGO_REGISTRY_TOKEN`
