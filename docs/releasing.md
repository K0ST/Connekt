# Releasing Connekt SDKs

This guide covers **how to verify packages, stage local artifacts, and publish a tagged release** (target `0.4.0`). To decide whether a candidate commit is ready to release, complete [Release Checks](./guide/release-checks.md) first. *(This file is excluded from the public VitePress docs build via `srcExclude`.)*

Connekt uses a single canonical version stored in [`VERSION`](https://github.com/K0ST/Connekt/blob/main/VERSION) across the Rust Hub and all client SDKs:

| Component | Path | Artifact / Package | Registry / Channel |
| :--- | :--- | :--- | :--- |
| Rust Hub SDK | `server/connekt-core` | `connekt-hub` (`.crate`) | crates.io |
| PC Hub Server | `server/connekt-hub` | `connekt-hub` & `connekt-hub-headless` (macOS / Linux / Windows) | GitHub Releases |
| Android Client SDK | `clients/android` | `dev.mobra:connekt-client` & `dev.mobra:connekt-client-no-op` | Maven Central (`mobra.dev`) |
| iOS & macOS Client SDK | `Package.swift` (root) | `ConnektClient` & `ConnektClientNoOp` (SwiftPM + `PrivacyInfo.xcprivacy`) | GitHub Tag (`https://github.com/K0ST/Connekt`) & Swift Package Index |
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

1. The version check compares the SDKs, handshakes, website, demos, and installation examples with `VERSION`. It also checks that SDK code contains no Demo references.
2. **Rust** packages the crate with the workspace lockfile, then unpacks it for an external Cargo application. The application starts a loopback Hub, checks that a LAN-only policy excludes ADB, and registers a file handler. The build also checks the full and headless binaries, including their different HTTP routes.
3. **Android** checks the AAR, sources, documentation, POM, manifest, native `libconnekt_rename.so` packaging (included in `connekt-client`, excluded from `connekt-client-no-op`), and dependency lists. A separate Gradle app resolves both SDKs exclusively from the staged Maven repository and runs the same public API tests against the normal SDK in debug and the no-op SDK in release.
4. **Swift** stages the standalone package and tarball. On macOS an external SwiftPM project exercises both products, including file handling, connection policy, and no-op parity, and verifies the privacy manifest.
5. **npm** installs the Web Client and Node.js Hub into separate clean projects from a temporary registry with install scripts disabled. After the registry closes, the clients exchange requests, check connection state, transfer and verify a file, test rejection, and stop the Hub. This also checks the matching runtime, the missing optional package, and the full Hub. For the same type checks as CI, set `CONNEKT_TYPE_TOOLS` to a local `node_modules` directory containing TypeScript and `@types/node`. The browser example compiles with DOM types and the Node example compiles with Node types.
6. **Python** installs the local wheel offline into a fresh virtual environment. With an empty `PATH`, it starts the bundled Hub, exercises file registration, and checks that a LAN-only policy disables both USB transports.

## Check file transfers locally

With the two Android File Lab apps and iPhone Debug demo installed as described below, run `make check-files` on the Mac. Export `FILE_HOST`, `IPHONE`, and `IOS_BUNDLE_ID` first. This builds the JS SDK and debug Hub, runs Chrome in temporary profiles, then tests the two Android devices and the iPhone in sequence. The run includes the connection policy checks on the first Android phone and on the iPhone. It does not install apps. Use the individual commands below when only some devices are available.

For the 10 GiB single-phone USB + Wi-Fi multipath round-trip check (with mid-download Wi-Fi interruption), export `ANDROID_SERIAL` and `FILE_HOST` and run:

```sh
make check-file-large-android
```

On macOS without an iPhone attached, run the loopback Swift + Rust pairing suite (also executed inside `make check` and CI):

```sh
python3 tools/check/paired-ios.py --loopback
```

## Test file transfers on two Android phones

Use two USB-connected test phones with ADB authorized and Wi-Fi on the same trusted LAN as the computer. Allow enough free space for a source and destination on each device. The debug-only File Lab app has a separate package and private storage. It uses port 39161 and leaves the system Wi-Fi setting alone. Run from the repository root.

```sh
node tools/release/build-js.mjs
cargo build --manifest-path server/Cargo.toml -p connekt-runtime
./examples/android-demo/gradlew -p examples/android-demo :file-lab:assembleDebug
adb devices -l
# Install on each selected test phone. Confirm the system prompt if needed.
adb -s SERIAL install -r examples/android-demo/file-lab/build/outputs/apk/debug/file-lab-debug.apk
node tools/check/file-devices.mjs
DUPLEX_ONLY=1 FILE_MIB=1024 node tools/check/file-devices.mjs
```

Set `FILE_HOST` to the computer's LAN IP if it has multiple interfaces. The first run transfers 32 MiB files in both directions while sampling request latency. It checks that one phone still saves the file when the other declines or the sender cancels just the other copy. It also tests phone-to-phone forwarding, UTF-8 metadata, byte limits, private storage, duplicate names, exact paths, and writable Android document URIs. A private test provider simulates denial, missing documents, unsupported destinations, and insufficient space without changing device settings or filling the disk.

During a transfer the runner removes the test app's USB connection. It then runs the two-connection check below, disconnects the remaining Wi-Fi connection for about two seconds, verifies recovery, and restores USB. Other apps keep their connections. Set `ANDROIDS=FIRST_SERIAL,SECOND_SERIAL` to select the phones. Reverse the order for a second run to exercise both as the first phone.

To test two LAN connections on one Android device, keep ADB connected for launching File Lab and checking saved files. Run this command with the serial of the test device:

```sh
ANDROID_SERIAL=SERIAL FILE_HOST="$FILE_HOST" node tools/check/file-devices.mjs --links
```

The Mac forwards two local ports to the same Hub and counts traffic on each connection. The runner interrupts the standby and then the active connection during separate 4 MiB transfers. It checks the saved bytes, the app's address, and continued availability. A third transfer verifies that a recovered LAN connection waits its turn. Both connections can share one Wi-Fi radio. This test does not measure aggregate bandwidth across networks.

For a short [connection policy](./guide/architecture.md#connection-policy) check, install the current File Lab build on one wired Android device. The test uses ports 39162 and 39163. It interrupts only the test connections and checks the SHA-256 of two 4 MiB files on the phone. First LAN gives way to USB and returns. Then the Client permits USB only, refuses a manual LAN address, and waits for the cable path to return.

```sh
ANDROID_SERIAL=SERIAL FILE_HOST="$FILE_HOST" node tools/check/connection-policy.mjs
```

For the corresponding iPhone check, append `--policy` to the `--links` command in [Test verified files on an iPhone over Wi-Fi](#test-verified-files-on-an-iphone-over-wi-fi). It checks a LAN-only Client with two connections over Wi-Fi and a Hub that prefers USB. It does not exercise the iPhone cable.

The regular run delays one phone's decision and cancels another file waiting for that phone. The other phone must still upload, download, and answer a request. The runner also drops successful save replies at the sender. It checks that the sender reports `unconfirmed`, queries the same attempt, and leaves exactly one verified copy on each phone. Another group send keeps one phone offline past the session timeout. The other must answer a ping and save the file while the first is offline. On reconnect the first must have no partial file and accept a new transfer.

The second run sends four 1 GiB files in parallel. Each block has a sequence number and each sender uses a different data pattern. The runner checks hashes against actual stored bytes and removes its own generated files. CI builds the test app and runs the hardware-independent tests. Run the phone tests locally. After testing, remove the dedicated app from each test phone with `adb -s SERIAL uninstall dev.mobra.connekt.filelab`.

For a repeatable comparison, use the same Mac, phones, USB ports, and test order on both revisions. Run the regular test first, then collect three samples:

```sh
for i in 1 2 3; do
  DUPLEX_ONLY=1 FILE_MIB=128 node tools/check/file-devices.mjs || exit 1
done
```

Each `FILE_BENCH` line covers both uploads and both downloads. Divide the combined size by the time from starting the four tasks to the last receipt. This includes generating the uploads on the phones. The runner waits for any outstanding timing request before reading the files again to verify them. Both steps are outside the transfer timer. The script samples request times to the first phone and resident memory on the Mac. Compare the median throughput and per-run p95 latency. Check the slowest request and the largest memory sample separately.

## Test verified files on an iPhone over Wi-Fi

Install the current **Debug** build of ConnektDemo from Xcode. Pair the iPhone with this Mac, unlock it, and put both on the same trusted network. Set `IPHONE` to its identifier from `xcrun devicectl list devices`, `IOS_BUNDLE_ID` to the installed demo's bundle ID, and `FILE_HOST` to the Mac's LAN IPv4 address. Build the JS and Rust components as above.

```sh
IPHONE="$IPHONE" IOS_BUNDLE_ID="$IOS_BUNDLE_ID" FILE_HOST="$FILE_HOST" node tools/check/file-iphone.mjs
IPHONE="$IPHONE" IOS_BUNDLE_ID="$IOS_BUNDLE_ID" FILE_HOST="$FILE_HOST" node tools/check/file-iphone.mjs --links
```

The runner launches a test view using a fresh app ID. Allow Local Network access if prompted. The first command sends a 16 MiB sample to the private inbox, a temporary directory, and an exact file URL. It also checks rejection and mid-transfer cancellation. The second command runs the same two-connection check as Android (append `--policy` to also check a LAN-only iPhone policy against a USB-preferring Hub). Each saved file travels back to the Mac for a SHA-256 comparison. The runner removes its own files. Launch the demo normally to return to the regular UI. Both commands use Wi-Fi only and run separately from the USB demo tests.

## Test Android USB accessory mode (AOA)

Build `:file-lab:assembleDebug` in `examples/android-demo`, install the APK, run `make build-js`, and build the Hub runtime (`cargo build --manifest-path server/Cargo.toml -p connekt-runtime`). The following check uses the public Node Hub API and restricts the session to USB. Pass the actual model reported by Android and an ID from `--list`. See [Android USB Accessory](./guide/android-usb.md) for host driver notes.

```sh
export PATH="$PWD/server/target/debug:$PATH"
node tools/check/android-usb.mjs --list
node tools/check/android-usb.mjs --mode aoa --device "$PHONE_ID" --model "$MODEL" --pure --contention
```

For `--pure`, turn off USB debugging on the selected phone first, then obtain a fresh ID. Open File Lab and allow the accessory on the phone when asked. The test checks the same physical port for USB ID `18d1:2d00` with no ADB interface, verifies both directions for messages, requests, and streams, and compares the returned file byte for byte. Repeat without unplugging to check a new Hub instance. For a second phone, add `--also-device "$SECOND_ID" --also-model "$SECOND_MODEL"`. For a wired debugging device run `--mode adb --model "$MODEL"`, or choose its device ID with `--mode auto --expect adb` to verify that an existing wired ADB connection is retained. Use `--mode auto --expect aoa --pure` for a phone with debugging off. These steps require hardware and sit outside the default CI run.

## Rehearse npm packaging locally

Keep the four `optionalDependencies` in `clients/js/hub/package.json` pinned to the exact `VERSION`. Keep `@connekt/client` independent of the Hub. A previously published npm version cannot be replaced.

For the host build, run `./tools/release/release-local.sh --verify-only`. To test all four packages on a supported Mac or Linux host, put the four **headless** archives from the same build in `hub-archives/`. Use the matching **full** executable for the webpage checks. These commands publish nothing.

```bash
out="$(mktemp -d)"
python3 tools/release/npm_packages.py pack "$out" --archives hub-archives
type_tools="$(mktemp -d)"
npm install --prefix "$type_tools" --ignore-scripts --no-audit --no-fund typescript@5.9.3 @types/node@22.20.7
python3 tools/release/verify-npm.py "$out" --all-platforms --full-hub ./connekt-hub --type-tools "$type_tools/node_modules"
python3 -B tools/release/test_npm_packages.py -v
python3 -B tools/release/test_release.py -v
```

CI and the release workflow compile two strict TypeScript projects against the installed packages. The Node.js project has no browser types. The Web project has no Node.js types. For offline local checks, point `--type-tools` at an existing installation or omit the flag to skip compilation. The SDKs themselves do not install these tools.

The packer reads the headless archives produced by `build-hub-binaries` and includes the executable, license, and third-party notices in each package. npm selects a package using `os`, `cpu`, and, for Linux, `libc`.

| npm package | Rust target |
| --- | --- |
| `@connekt/hub-darwin-arm64` | `aarch64-apple-darwin` |
| `@connekt/hub-darwin-x64` | `x86_64-apple-darwin` |
| `@connekt/hub-linux-x64` | `x86_64-unknown-linux-gnu` (glibc) |
| `@connekt/hub-win32-x64` | `x86_64-pc-windows-msvc` |

The checks record tarball downloads for fresh installs and repeat `npm ci` for all four targets with one shared lockfile. Only the host executable runs. The other installs simulate npm's platform selection. Separate cases cover musl, an unsupported CPU, and `--omit=optional`. On macOS the test blocks external connections and device access, clears `PATH`, then calls `ConnektHub.create()` without options. The release-order tests simulate npm responses, including an existing client with different contents. That case must stop before any upload.

## Automated tag release (`.github/workflows/release.yml`)

Update `VERSION`, the SDKs, both native Demos, the website, and the four npm version pins together. Run `python3 -B tools/release/check_versions.py` to catch mismatches. Run `make check-release` and create a matching tag only when ready to publish:

```bash
# Example only -- tag MUST match VERSION (do NOT push tags during doc review/testing)
tag="v$(cat VERSION)"
git tag "$tag"
git push origin "$tag"
```

### Order of publication

1. **Verify every platform.** Actions checks the tag against `VERSION`, runs the automated suites, and compiles the packaged Rust crate. It tests Swift and `paired-ios.py --loopback` on macOS, builds the iOS Demo for the simulator, exercises the Web Demo in Chrome, checks both Android SDKs in temporary Maven repositories, builds both Demo APKs, and builds full and headless Hub archives for four targets. It checks npm installation for all four targets, builds four Python wheels, and runs the Linux Hub through both SDKs. It also checks the ten GitHub assets, generates their checksums, and verifies the release website.
2. **Check before uploading.** For a real release, Actions checks the required settings and looks up GitHub Release and each enabled registry. It checks all six npm versions and compares the contents of existing npm packages and Python wheels. A conflict, a failed lookup, or an existing GitHub Release without explicit overwrite permission stops the run. These checks cannot prove that a registry will accept a write.
3. **Publish npm first.** Actions verifies the tag still points to the same commit, then rechecks all six versions. It skips identical packages and uploads missing packages one at a time, in order of the four platform packages, `@connekt/hub`, then `@connekt/client`. After each upload it waits until npm returns the expected SHA-512 digest. If this job fails, is cancelled, or is skipped, all later publication jobs stay blocked.
4. **Publish the remaining packages in parallel.** PyPI receives the verified wheels. Maven Central and crates.io build from the same verified commit and skip existing versions. Each of these registries has its own switch.
5. **Create the GitHub Release and update the website.** A failure in any enabled registry blocks both steps. The GitHub Release gets the eight Hub archives, two APKs, and `SHA256SUMS.txt`. The Pages workflow on `main` then deploys the checked site for the matching version. A verification-only run never supplies a site for deployment.

SwiftPM resolves Git tags directly. Pushing a tag can make it available to Swift users before any Actions job runs. The GitHub Release and its downloadable assets wait for npm.

### Settings and retries

| Destination | GitHub configuration |
| --- | --- |
| npm (required for a real release) | `ENABLE_NPM_PUBLISH=true` and `NPM_TOKEN` with publish access to all six names |
| Maven Central | `ENABLE_MAVEN_CENTRAL=true`, `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD`, `SIGNING_IN_MEMORY_KEY` and `SIGNING_IN_MEMORY_KEY_PASSWORD` |
| PyPI | `ENABLE_PYPI_PUBLISH=true` and a Trusted Publisher for `connekt-hub` pointing to `K0ST/Connekt` and `release.yml` |
| crates.io | `ENABLE_CRATES_PUBLISH=true` and `CARGO_REGISTRY_TOKEN` for `connekt-hub` |

A manual run requires an existing tag with all release scripts. Keep `publish_registries=false` (the default) for build and installation checks only. No registry preflight, public uploads, or GitHub Release creation run in this mode. A real release with npm disabled or its token missing fails before uploading.

After a temporary failure, use **Re-run failed jobs** on the same run to retain verified packages. Registries keep previously uploaded files. The npm job checks them again and resumes with the first missing package. If contents differ, stop and investigate before choosing a new version. Use `allow_overwrite=true` only to deliberately replace existing GitHub Release assets. This does not allow replacing npm or Python packages.

## Website version

Set the website version in `docs/.vitepress/sdks.ts` to match `VERSION` (`0.4.0`). For a release candidate, set `preview = false` before tagging. Run `make docs-build RELEASE=1` to check the rendered version, package links, local links, file references, and example syntax. A preview banner blocks a release build.

GitHub Pages only allows deployments from `main`. Merge the workflow and documentation changes into `main` before tagging. Until the latest GitHub Release matches `VERSION`, the Pages workflow leaves the public site untouched. After a successful publishing run, it picks up the static files built from the tag. Later documentation changes on `main` rebuild the current published version. To retry a failed deployment, run **Deploy Docs to GitHub Pages** from `main`.
