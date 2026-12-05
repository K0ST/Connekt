# Releasing Connekt SDKs

Connekt uses a single canonical version stored in [`VERSION`](../VERSION) across the server and all client SDKs:

| Component | Path | Artifact / Package | Registry |
| --- | --- | --- | --- |
| Rust Core | `server/connekt-core` | `connekt-core` (`.crate`) | crates.io |
| PC Hub Server | `server/connekt-hub` | `connekt-hub` (full & `--no-default-features` headless binaries) | GitHub Releases / crates.io |
| Android Client SDK | `clients/android` | `com.connekt:connekt-sdk` & `com.connekt:connekt-sdk-no-op` | Maven Central |
| iOS Client SDK | `clients/ios` | `Connekt` & `ConnektNoOp` (SwiftPM + `PrivacyInfo.xcprivacy`) | Git Tag / Swift Package Index |
| JS / TS Client SDK | `clients/js` | `@connekt/client` (`.`, `./peer`, `./protocol`, `./sidecar`) | npm |
| Python Client SDK | `clients/python` | `connekt` (`.whl` + `.tar.gz`) | PyPI |

## Local Release & Consumer Verification

Run the end-to-end local release pipeline (builds, packages, publishes locally to `~/.m2` and `dist/release/<VERSION>/`, and tests every artifact from isolated consumer environments — **never pushes to remote registries**):

```bash
./tools/release/release-local.sh
# or simply:
make release-local
```

What it verifies automatically:

1. **Version & Purity Gate**: Ensures all 5 manifests match `VERSION` and verifies 0 Demo references in all 6 core SDK source trees (`server/connekt-core`, `clients/{android,ios,js,python}`).
2. **Rust**: Packages `connekt-core-<ver>.crate` (excluding local emulator examples), builds both full (`web-ui`) and headless (`--no-default-features`) `connekt-hub` release binaries, and boots the headless binary to verify `/api/v1/health` (`web_ui: false`) + `/sdk/connekt-peer.js` return `200` while `/`, `/m`, and `/demo/renderers.js` return `404`.
3. **Android**: Publishes `connekt-sdk` and `connekt-sdk-no-op` to `~/.m2/repository` and `dist/release/<ver>/maven/`, validating POM metadata, ProGuard rules, and AAR manifests (confirming `no-op` carries zero permissions and zero `ContentProvider`).
4. **iOS**: Stages a clean standalone SwiftPM package, builds and tests an external Swift consumer project importing both `Connekt` and `ConnektNoOp`, and verifies `PrivacyInfo.xcprivacy` is present in the built bundle.
5. **npm**: Compiles `clients/js/dist/*.{js,d.ts}`, packs `@connekt/client` `.tgz` (verifying zero `src/` or `test/` leakage), installs it into a fresh directory outside the repo, and runs a real E2E RPC between `@connekt/client/peer` and `@connekt/client/sidecar`.
6. **Python**: Builds `connekt-<ver>-py3-none-any.whl` and `.tar.gz`, installs the wheel into a fresh `venv`, and runs a live Sidecar smoke test against the headless release binary.

## Promoting to Remote Registries (When Ready)

Once `make check` and `make release-local` both pass cleanly on a release tag `vX.Y.Z`:

- **npm**: `cd clients/js && npm publish --access public`
- **PyPI**: `twine upload dist/release/X.Y.Z/python/*`
- **crates.io**: `cargo publish --manifest-path server/Cargo.toml -p connekt-core` (then `connekt-hub`)
- **Maven Central**: configure Sonatype Central / signing credentials and run `./clients/android/gradlew -p clients/android :connekt-sdk:publish :connekt-sdk-no-op:publish`
- **iOS SwiftPM**: push the clean `clients/ios/` package tag `vX.Y.Z` (or release mirror repository)
