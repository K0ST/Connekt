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

## Before creating a tag

Run `make check-release` on the candidate checkout with the [Chrome and three-phone test setup](./guide/release-checks.md). This runs the automated suites, builds the iOS Demo, verifies packages in a temporary directory, then checks Chrome and the phones against the release Hub. Add `INSTALL=1` to update the Android demos. The tag workflow runs the automated tests and has no access to these phones.

## Local Release & Consumer Verification

Run the end-to-end local release pipeline (builds, packages, publishes locally to `~/.m2` and `dist/release/<VERSION>/`, and verifies every artifact from isolated clean consumers — **never pushes to remote registries**):

```bash
make release-local
```

What it verifies automatically:

1. **Version & Purity Gate**: Checks package versions against `VERSION` and checks all six SDK source trees for demo references.
2. **Rust**: Packages `connekt-core-<ver>.crate`, builds both full and headless `connekt-hub` release binaries, and smoke-tests the headless binary (`/api/v1/health`, `/sdk/connekt-peer.js`, demo routes `404`).
3. **Android**: Publishes `dev.mobra.connekt:connekt-sdk` and `connekt-sdk-no-op` to `~/.m2` and `dist/release/<ver>/maven/` via `com.vanniktech.maven.publish`, verifying `.aar`, `-sources.jar`, `-javadoc.jar`, `.pom`, ProGuard rules, and manifests.
4. **iOS**: Runs `swift test` against root `Package.swift`, stages a clean standalone SwiftPM package, builds and tests an external Swift consumer importing both `Connekt` and `ConnektNoOp`, and verifies `PrivacyInfo.xcprivacy`.
5. **npm**: Packs `@connekt/client` into a single `.tgz`, installs it offline in a clean project, and runs a request against the headless Hub.
6. **Python**: Builds `connekt-<ver>-py3-none-any.whl` and `.tar.gz`, installs into a fresh `venv`, and runs a live Sidecar smoke test.

## Automated Tag Release (`.github/workflows/release.yml`)

Pushing a tag matching `VERSION` triggers the full multi-platform release workflow:

```bash
git tag v0.2.0
git push origin v0.2.0
```

- **Pre-publish verification & build gate (all must succeed before any release or registry upload runs)**:
  - `verify`: Pins checkout strictly to the target tag commit, verifies `VERSION` matches the tag, validates all packaging prerequisites (`LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.md`, release scripts, Gradle wrappers) in that tag's tree, checks unified package & SDK handshake version consistency across all 8 version files (`server/Cargo.toml`, `clients/android/gradle.properties`, `clients/python/pyproject.toml`, `clients/python/connekt/__init__.py`, `clients/js/package.json`, and Swift/Android/JS `sdkVersion`), and runs full cross-platform verification (`tools/check/check-all.sh`, including all categorized JS `npm test` suites and `:connekt-sdk-no-op:testDebugUnitTest` / `lintDebug`)
  - `verify-swift`: Runs Apple SwiftPM tests (`Connekt` & `ConnektNoOp`) on macOS
  - `build-hub-binaries`: Builds 4-target `connekt-hub` (full + headless) archives (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`)
  - `build-android-demo`: Assembles Android Demo APKs (`appA` + `appB`)
- **GitHub Release (always runs on tag push once the gate passes; zero extra secrets needed)**:
  - Attaches all `connekt-hub` archives, Android Demo APKs, and `SHA256SUMS.txt` to the GitHub Release (refusing to overwrite an existing tag unless `allow_overwrite=true` is explicitly set via manual dispatch)
  - iOS SwiftPM automatically resolves `https://github.com/K0ST/Connekt` at the new tag
- **Optional Registry Jobs (gated on the exact same 4 build/verify jobs; enabled individually via GitHub Repository Variables & Secrets)**:
  - **Maven Central**: Variable `ENABLE_MAVEN_CENTRAL=true` + Secrets `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD`, `SIGNING_IN_MEMORY_KEY`, `SIGNING_IN_MEMORY_KEY_PASSWORD` (checks `connekt-sdk` and `connekt-sdk-no-op` independently so partial failures can be retried safely without overwriting already-published artifacts)
  - **npm**: Variable `ENABLE_NPM_PUBLISH=true` + Secret `NPM_TOKEN` (publishes `@connekt/client`)
  - **PyPI**: Variable `ENABLE_PYPI_PUBLISH=true` + PyPI Trusted Publisher configured for `K0ST/Connekt` / `.github/workflows/release.yml` (no token required)
  - **crates.io**: Variable `ENABLE_CRATES_PUBLISH=true` + Secret `CARGO_REGISTRY_TOKEN`
- **Manual `workflow_dispatch`**: Requires specifying an existing Git tag explicitly (no hardcoded historical default). The checked-out tag commit must contain all packaging prerequisites (e.g. `THIRD_PARTY_NOTICES.md`); the workflow never copies notice files across commits or branches.
