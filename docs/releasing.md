# Releasing Connekt SDKs

Connekt uses a single canonical version stored in [`VERSION`](../VERSION) across all 6 distributable SDKs:

| Platform | Artifact / Package | Registry |
| --- | --- | --- |
| Rust Core | `connekt-core` (`.crate`) | crates.io |
| PC Sidecar Daemon | `connekt-daemon` (full & `--no-default-features` headless binaries) | GitHub Releases / crates.io |
| Android SDK | `com.connekt:connekt-sdk` & `com.connekt:connekt-sdk-no-op` (`.aar`, `-sources.jar`, `.pom`) | Maven Central |
| iOS SDK | `Connekt` & `ConnektNoOp` (SwiftPM package with `PrivacyInfo.xcprivacy`) | Git Tag / Swift Package Index |
| JS / TS SDK | `@connekt/client` (`.`, `./peer`, `./protocol`, `./sidecar` compiled `dist/*.js` + `.d.ts`) | npm |
| Python SDK | `connekt` (`.whl` + `.tar.gz`) | PyPI |

## Local Release & Consumer Verification

Run the end-to-end local release pipeline (builds, packages, publishes locally to `~/.m2` and `dist/release/<VERSION>/`, and tests every artifact from isolated consumer environments — **never pushes to remote registries**):

```bash
./tools/release-local.sh
```

What it verifies automatically:

1. **Version & Purity Gate**: Ensures all 5 manifests match `VERSION` and verifies 0 Demo references in all 6 core SDK source trees.
2. **Rust**: Packages `connekt-core-<ver>.crate` (excluding local emulator examples), builds both full (`web-ui`) and headless (`--no-default-features`) release binaries, and boots the headless binary to verify `/api/v1/health` (`web_ui: false`) + `/sdk/connekt-peer.js` return `200` while `/`, `/m`, and `/demo/renderers.js` return `404`.
3. **Android**: Publishes `connekt-sdk` and `connekt-sdk-no-op` to `~/.m2/repository` and `dist/release/<ver>/maven/`, validating POM metadata, ProGuard rules, and AAR manifests (confirming `no-op` carries zero permissions and zero `ContentProvider`).
4. **iOS**: Stages a clean standalone SwiftPM package, builds and tests an external Swift consumer project importing both `Connekt` and `ConnektNoOp`, and verifies `PrivacyInfo.xcprivacy` is present in the built bundle.
5. **npm**: Compiles `clients/ts/dist/*.{js,d.ts}`, packs `@connekt/client` `.tgz` (verifying zero `src/` or `test/` leakage), installs it into a fresh directory outside the repo, and runs a real E2E RPC between `@connekt/client/peer` and `@connekt/client/sidecar`.
6. **Python**: Builds `connekt-<ver>-py3-none-any.whl` and `.tar.gz`, installs the wheel into a fresh `venv`, and runs a live Sidecar smoke test against the headless release binary.

## Promoting to Remote Registries (When Ready)

Once `./tools/check-all.sh` and `./tools/release-local.sh` both pass cleanly on a release tag `vX.Y.Z`:

- **npm**: `cd clients/ts && npm publish --access public`
- **PyPI**: `twine upload dist/release/X.Y.Z/python/*`
- **crates.io**: `cargo publish --manifest-path pc/Cargo.toml -p connekt-core` (then `connekt-daemon`)
- **Maven Central**: configure Sonatype Central / signing credentials and run `./android/gradlew -p android :connekt-sdk:publish :connekt-sdk-no-op:publish`
- **iOS SwiftPM**: push the clean `ios/` package tag `vX.Y.Z` (or release mirror repository)
