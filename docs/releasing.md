# Releasing Connekt SDKs

This guide covers **how to verify packages, stage local artifacts, and publish a tagged release**. To decide whether a candidate commit is ready to release, complete [Release Checks](./guide/release-checks.md) first. *(This file is excluded from the public VitePress docs build via `srcExclude`.)*

Connekt uses a single canonical version stored in [`VERSION`](https://github.com/K0ST/Connekt/blob/main/VERSION) across the Rust Hub and all client SDKs:

| Component | Path | Artifact / Package | Registry / Channel |
| :--- | :--- | :--- | :--- |
| Rust Hub SDK | `server/connekt-core` | `connekt-hub` (`.crate`) | crates.io |
| PC Hub Server | `server/connekt-hub` | `connekt-hub` & `connekt-hub-headless` (macOS / Linux / Windows) | GitHub Releases |
| Android Client SDK | `clients/android` | `dev.mobra:connekt-client` & `dev.mobra:connekt-client-no-op` | Maven Central (`mobra.dev`) |
| iOS Client SDK | `Package.swift` (root) | `ConnektClient` & `ConnektClientNoOp` (SwiftPM + `PrivacyInfo.xcprivacy`) | GitHub Tag (`https://github.com/K0ST/Connekt`) & Swift Package Index |
| Web Client and Node.js Hub | `clients/js` | `@connekt/client`, `@connekt/hub` and four optional `@connekt/hub-*` packages | npm |
| Python Hub SDK | `clients/python` | `connekt-hub` (four platform wheels) | PyPI (Trusted Publishing / OIDC) |
| Android Demo APKs | `examples/android-demo` | `connekt-demo-android-appA` & `appB` (`.apk`) | GitHub Releases |

## Impact by command

Know what each step modifies on your machine or remotes before running it:

| Command | Local side effects | Remote side effects |
| :--- | :--- | :--- |
| `./tools/release/release-local.sh --verify-only` (also invoked by `make check-release`) | Uses temporary directories only. Leaves `dist/release/<VERSION>/` and `~/.m2/repository` untouched. | **None.** |
| `make release-local` | **Deletes and rebuilds `dist/release/<VERSION>/`** and **publishes locally into `~/.m2/repository`**. | **None.** |
| `git tag vX.Y.Z && git push origin vX.Y.Z` | Creates a local Git tag. | **Starts a real release.** SwiftPM can see the tag immediately. Actions verifies all packages, publishes npm first, then publishes to the other enabled registries before creating the GitHub Release and updating the website. |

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

1. **Version & purity gate**: Checks package versions, SDK handshakes, the website, Android and iOS Demo versions, and install instructions against `VERSION`. Scans six SDK source trees for Demo references.
2. **Rust**: Runs `cargo package --allow-dirty` to build and compile the packaged crate, checks that `examples/` is absent, builds full and headless `connekt-hub` release binaries, and smoke-tests the headless binary (`/api/v1/health`, `/sdk/connekt-client.js`, demo routes `404`).
3. **Android**: Publishes `connekt-client` and `connekt-client-no-op` to the target Maven directory via `com.vanniktech.maven.publish`, then inspects `.aar`, `-sources.jar`, `-javadoc.jar`, `.pom`, `proguard.txt`, and `AndroidManifest.xml` (confirming `connekt-client-no-op` has no `ConnektInitProvider`, no `<uses-permission>`, and no `kotlinx-coroutines-android`; does **not** compile an external Android consumer app inside this script).
4. **iOS / SwiftPM**: Stages a standalone SwiftPM package and tarball. **On macOS only**, builds and tests an isolated external SwiftPM consumer (`ConsumerApp` linking `ConnektClient` and `NoOpConsumerApp` linking `ConnektClientNoOp`) and verifies `PrivacyInfo.xcprivacy`. This external consumer step is **skipped on non-macOS hosts**.
5. **npm** packs the Web Client, Node.js Hub and host runtime. A temporary local registry records which tarballs npm downloads into empty projects with install scripts disabled. After the registry closes, the checks start the installed Hub, exchange requests between the projects, stop it, and exercise the full Hub via an explicit path and via `PATH`.
6. **Python** builds a wheel with the local Headless Hub, installs it offline in a fresh virtual environment and calls `ConnektHub.create(usb=False)` with an empty `PATH`.

## Rehearse npm packaging locally

Keep the four `optionalDependencies` in `clients/js/hub/package.json` pinned to the exact `VERSION`. Keep `@connekt/client` independent of the Hub. A previously published npm version cannot be replaced.

For the host build, run `./tools/release/release-local.sh --verify-only`. To test all four packages on a supported Mac or Linux host, put the four **headless** archives from the same build in `hub-archives/`. Use the matching **full** executable for the webpage checks. These commands publish nothing.

```bash
out="$(mktemp -d)"
python3 tools/release/npm_packages.py pack "$out" --archives hub-archives
python3 tools/release/verify-npm.py "$out" --all-platforms --full-hub ./connekt-hub
python3 -B tools/release/test_npm_packages.py -v
python3 -B tools/release/test_release.py -v
```

The packer reads the headless archives produced by `build-hub-binaries` and includes the executable, license and third-party notices in each package. npm selects a package using `os`, `cpu` and, for Linux, `libc`.

| npm package | Rust target |
| --- | --- |
| `@connekt/hub-darwin-arm64` | `aarch64-apple-darwin` |
| `@connekt/hub-darwin-x64` | `x86_64-apple-darwin` |
| `@connekt/hub-linux-x64` | `x86_64-unknown-linux-gnu` (glibc) |
| `@connekt/hub-win32-x64` | `x86_64-pc-windows-msvc` |

The checks record tarball downloads for fresh installs and repeat `npm ci` for all four targets with one shared lockfile. Only the host executable runs. The other installs simulate npm's platform selection. Separate cases cover musl, an unsupported CPU and `--omit=optional`. On macOS the test blocks external connections and device access, clears `PATH`, then calls `ConnektHub.create()` without options. The release-order tests simulate npm responses, including an existing client with different contents. That case must stop before any upload.

## Automated tag release (`.github/workflows/release.yml`)

Update `VERSION`, the SDKs, both native Demos, the website and the four npm version pins together. Run `python3 -B tools/release/check_versions.py` to catch mismatches. Run `make check-release` and create a matching tag only when ready to publish:

```bash
# Example only — tag MUST match VERSION (do NOT push tags during doc review/testing)
tag="v$(cat VERSION)"
git tag "$tag"
git push origin "$tag"
```

### Order of publication

1. **Verify every platform.** Actions checks the tag against `VERSION`, runs the automated suites and compiles the packaged Rust crate. It tests Swift on macOS, builds the iOS Demo for the simulator, exercises the Web Demo in Chrome, checks both Android SDKs in temporary Maven repositories, builds both Demo APKs and builds full and headless Hub archives for four targets. It checks npm installation for all four targets, builds four Python wheels, and runs the Linux Hub through both SDKs. It also checks the ten GitHub assets, generates their checksums and verifies the release website.
2. **Check before uploading.** For a real release, Actions checks the required settings and looks up GitHub Release and each enabled registry. It checks all six npm versions and compares the contents of existing npm packages and Python wheels. A conflict, a failed lookup or an existing GitHub Release without explicit overwrite permission stops the run. These checks cannot prove that a registry will accept a write.
3. **Publish npm first.** Actions verifies the tag still points to the same commit, then rechecks all six versions. It skips identical packages and uploads missing packages one at a time, in order of the four platform packages, `@connekt/hub`, then `@connekt/client`. After each upload it waits until npm returns the expected SHA-512 digest. If this job fails, is cancelled or is skipped, all later publication jobs stay blocked.
4. **Publish the remaining packages in parallel.** PyPI receives the verified wheels. Maven Central and crates.io build from the same verified commit and skip existing versions. Each of these registries has its own switch.
5. **Create the GitHub Release and update the website.** A failure in any enabled registry blocks both steps. The GitHub Release gets the eight Hub archives, two APKs and `SHA256SUMS.txt`. The Pages workflow on `main` then deploys the checked site for the matching version. A verification-only run never supplies a site for deployment.

SwiftPM resolves Git tags directly. Pushing a tag can make it available to Swift users before any Actions job runs. The GitHub Release and its downloadable assets wait for npm.

### Settings and retries

| Destination | GitHub configuration |
| --- | --- |
| npm (required for a real release) | `ENABLE_NPM_PUBLISH=true` and `NPM_TOKEN` with publish access to all six names |
| Maven Central | `ENABLE_MAVEN_CENTRAL=true`, `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD`, `SIGNING_IN_MEMORY_KEY` and `SIGNING_IN_MEMORY_KEY_PASSWORD` |
| PyPI | `ENABLE_PYPI_PUBLISH=true` and a Trusted Publisher for `connekt-hub` pointing to `K0ST/Connekt` and `release.yml` |
| crates.io | `ENABLE_CRATES_PUBLISH=true` and `CARGO_REGISTRY_TOKEN` for `connekt-hub` |

A manual run requires an existing tag with all release scripts. Keep `publish_registries=false` (the default) for build and installation checks only. No registry preflight, public uploads or GitHub Release creation run in this mode. A real release with npm disabled or its token missing fails before uploading.

After a temporary failure, use **Re-run failed jobs** on the same run to retain verified packages. Registries keep previously uploaded files. The npm job checks them again and resumes with the first missing package. If contents differ, stop and investigate before choosing a new version. Use `allow_overwrite=true` only to deliberately replace existing GitHub Release assets. This does not allow replacing npm or Python packages.

## Website version

Set the website version in `docs/.vitepress/sdks.ts` to match `VERSION`. For a release candidate, set `preview = false` before tagging. Run `make docs-build RELEASE=1` to check the rendered version, package links, local links, file references and example syntax. A preview banner blocks a release build.

GitHub Pages only allows deployments from `main`. Merge the workflow and documentation changes into `main` before tagging. Until the latest GitHub Release matches `VERSION`, the Pages workflow leaves the public site untouched. After a successful publishing run, it picks up the static files built from the tag. Later documentation changes on `main` rebuild the current published version. To retry a failed deployment, run **Deploy Docs to GitHub Pages** from `main`.
