# Releasing Connekt SDKs

This guide covers **how to verify packages, stage local artifacts, and publish a tagged release**. To decide whether a candidate commit is ready to release, complete [Release Checks](./guide/release-checks.md) first. *(This file is excluded from the public VitePress docs build via `srcExclude`.)*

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

## Impact by command

Know what each step modifies on your machine or remotes before running it:

| Command | Local side effects | Remote side effects |
| :--- | :--- | :--- |
| `./tools/release/release-local.sh --verify-only` (also invoked by `make check-release`) | Uses temporary directories only. Leaves `dist/release/<VERSION>/` and `~/.m2/repository` untouched. | **None.** |
| `make release-local` | **Deletes and rebuilds `dist/release/<VERSION>/`** and **publishes locally into `~/.m2/repository`**. | **None.** |
| `git tag vX.Y.Z && git push origin vX.Y.Z` | Creates a local Git tag. | **Triggers `.github/workflows/release.yml`** (creates GitHub Release; uploads to registries only if their `ENABLE_*` repository variables are enabled). Never push tags while reviewing or testing docs. |

## Before creating a tag

Run `make check-release` on the candidate checkout with the [Chrome and three-phone test setup](./guide/release-checks.md). Add `INSTALL=1` to update the Android demos and `UNPLUG=1` when testing USB/Wi-Fi handover changes. GitHub Actions has no access to your physical phones.

## Local packaging & verification (`release-local.sh`)

To validate artifacts **without** modifying `~/.m2/repository` or `dist/release/<VERSION>/`:

```bash
./tools/release/release-local.sh --verify-only
```

To stage local packages into `dist/release/<VERSION>/` and `~/.m2/repository` (overwriting any prior local build for the same `VERSION`, without pushing to remote registries):

```bash
make release-local
```

What `tools/release/release-local.sh` actually verifies per platform:

1. **Version & purity gate**: Checks all 8 package and SDK handshake version files against `VERSION` and scans all 6 core SDK source trees for demo references.
2. **Rust**: Packages `connekt-core-<ver>.crate` with `cargo package --allow-dirty --no-verify` (verifying `examples/` is absent; does **not** compile a separate external Rust consumer project), builds full and headless `connekt-hub` release binaries, and smoke-tests the headless binary (`/api/v1/health`, `/sdk/connekt-peer.js`, demo routes `404`).
3. **Android**: Publishes `connekt-sdk` and `connekt-sdk-no-op` to the target Maven directory via `com.vanniktech.maven.publish`, then inspects `.aar`, `-sources.jar`, `-javadoc.jar`, `.pom`, `proguard.txt`, and `AndroidManifest.xml` (confirming `connekt-sdk-no-op` has no `ConnektInitProvider`, no `<uses-permission>`, and no `kotlinx-coroutines-android`; does **not** compile an external Android consumer app inside this script).
4. **iOS / SwiftPM**: Stages a standalone SwiftPM package and tarball. **On macOS only**, builds and tests an isolated external SwiftPM consumer (`ConsumerApp` linking `Connekt` and `NoOpConsumerApp` linking `ConnektNoOp`) and verifies `PrivacyInfo.xcprivacy`. This external consumer step is **skipped on non-macOS hosts**.
5. **npm**: Packs `@connekt/client` into a `.tgz`, installs it offline into a clean temp project, and runs a live request against the headless Hub.
6. **Python**: Builds `.whl` and `.tar.gz`, installs offline into a fresh temp `venv`, and runs a live sidecar smoke test.

## Automated tag release (`.github/workflows/release.yml`)

Update `VERSION` and all 8 synced version files first, verify with `make check-release`, then push a tag whose version matches `VERSION` verbatim (`v0.2.0` below is an **example** — replace it with `v$(cat VERSION)`):

```bash
# Example only — tag MUST match VERSION (do NOT push tags during doc review/testing)
git tag v0.2.0
git push origin v0.2.0
```

- **Pre-publish build & verification gate** (all four jobs must pass before any release or registry upload runs):
  - `verify`: Checks out the exact tag commit, asserts `VERSION` matches the tag, validates packaging prerequisites (`LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.md`, release scripts, Gradle wrappers), checks all 8 version files, and runs `tools/check/check-all.sh`.
  - `verify-swift`: Runs Apple SwiftPM tests (`Connekt` & `ConnektNoOp`) on macOS.
  - `build-hub-binaries`: Builds 4-target `connekt-hub` (full + headless) archives (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`).
  - `build-android-demo`: Assembles Android Demo APKs (`appA` + `appB`).
- **GitHub Release** (runs automatically once the gate passes; no extra registry secrets needed):
  - Attaches all `connekt-hub` archives, Android Demo APKs, and `SHA256SUMS.txt` (refusing to overwrite an existing tag unless `allow_overwrite=true` is passed via manual dispatch).
  - SwiftPM resolves `https://github.com/K0ST/Connekt` at the new Git tag automatically.
- **Optional registry jobs** (each disabled by default until explicitly enabled via GitHub Repository Variables & Secrets):
  - **Maven Central**: Variable `ENABLE_MAVEN_CENTRAL=true` + Secrets `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD`, `SIGNING_IN_MEMORY_KEY`, `SIGNING_IN_MEMORY_KEY_PASSWORD`.
  - **npm**: Variable `ENABLE_NPM_PUBLISH=true` + Secret `NPM_TOKEN` (`@connekt/client`).
  - **PyPI**: Variable `ENABLE_PYPI_PUBLISH=true` + PyPI Trusted Publisher (OIDC) configured for `K0ST/Connekt` / `.github/workflows/release.yml`.
  - **crates.io**: Variable `ENABLE_CRATES_PUBLISH=true` + Secret `CARGO_REGISTRY_TOKEN` (`connekt-core`).
- **Manual `workflow_dispatch`**: Requires an explicit existing Git tag. The checked-out tag commit must already contain all packaging prerequisites (the workflow never copies notice files across commits or branches).
