# Release checks

This guide answers **whether a commit is ready to release**. For packaging side effects and tagging steps, see [`docs/releasing.md`](https://github.com/K0ST/Connekt/blob/main/docs/releasing.md).

Run `make check` for the automated suites without phones. For a full release check on macOS, run the following from the checkout you plan to tag and let it finish before starting another Hub:

```bash
make check-release INSTALL=1
```

This runs the automated suites, builds the iOS Demo for the simulator, verifies packages in a temporary directory (`release-local.sh --verify-only`), and tests the release Hub with Chrome and three physical phones. It does **not** touch `dist/release/`, `~/.m2/repository`, or any remote registry.

The three-phone matrix exercises the interactive demos and core transport failover. For the full [File Transfers](../file-transfer.md) device suite, follow the [device setup instructions](https://github.com/K0ST/Connekt/blob/main/docs/releasing.md#check-file-transfers-locally) and run `make check-files` separately. It tests Chrome, two Android devices, and an iPhone over Wi-Fi—checking saved bytes, cancellation, per-recipient results, lost replies, short and long outages, and simulated Android storage errors.

On Android and iPhone, `make check-files` also tests a second LAN connection to the same Hub. It interrupts each connection separately during a transfer, checks the saved bytes, and verifies the app stays online. It also verifies that the first Android phone can switch to USB mid-file and cannot bypass a USB-only policy, and that the iPhone can require LAN.

For multi-gigabyte USB + Wi-Fi multipath aggregation and interruption recovery on Android, run `make check-file-large-android` with `ANDROID_SERIAL` and `FILE_HOST` set. It builds the release Hub, sends a **10 GiB** file to Android File Lab and uploads it back (`--round-trip`), interrupts and restores Wi-Fi mid-download (`--interrupt-wifi`), confirms payload bytes flowed over both USB and Wi-Fi, and compares the full SHA-256 on-device and on return.

## Verification entrypoints & limits

For changes to USB pairing and wireless reconnection, install the File Lab APK on two USB Android devices that share a local network with the Mac. From the repository root, run `make check-pairing`. It tests USB pairing, simulated cable loss, a file sent over encrypted Wi-Fi to both phones, restarting both apps, another Hub claiming the same product ID, and revocation on either side.

To exercise Android 17's runtime Local Network permission, build `:file-lab:assembleDebug` with `-PfileLabLocalNetworkPermission=true` in `examples/android-demo`. Install the APK from `file-lab/build/local-network-test/outputs/apk/debug/` on a USB phone running API 37 or later. Run `ANDROID_SERIAL=<serial> PATH="$PWD/server/target/debug:$PATH" node tools/check/paired-android-permission.mjs` from the repository root. It tests denial, grant, and revocation on the separate test app and restores its initial permission setting.

On macOS, `python3 tools/check/paired-ios.py` runs the real Swift SDK against the Rust Hub using Bonjour discovery (only the USB hardware connection is simulated). Both `make check` on macOS and CI run `python3 tools/check/paired-ios.py --loopback` to exercise the same signed pairing and encrypted TLS wireless exchange without depending on multicast on hosted runners.

To run that check on an iPhone, install the current signed Debug Demo, keep the phone unlocked on the same LAN as the Mac, and run `python3 tools/check/paired-ios.py --iphone "$IOS_UDID" --bundle-id "$IOS_BUNDLE"`. The test interrupts only its USB data connection, then restarts both apps, changes the Hub port, checks a wireless reply, and makes the iPhone forget the test Hub.

To test iPhone permission changes, turn off the Demo's switch under **Settings -> Privacy & Security -> Local Network**, keep the cable connected, and run `python3 tools/check/paired-ios.py --iphone "$IOS_UDID" --bundle-id "$IOS_BUNDLE" --permission-cycle`. The test verifies that a request still succeeds over USB with no Wi-Fi connection. When the terminal prompts, turn the switch back on and press Enter; the runner reopens the Demo, restarts the Hub with its test USB link disabled, verifies wireless reconnection after a port change, and removes the test pairing from the iPhone.

Each command and CI workflow checks a distinct subset:

| Entrypoint | What it actually verifies | Limits (what it does NOT check) |
| :--- | :--- | :--- |
| **`make check`** (`tools/check/check-all.sh`) | Builds JS bundle, checks SDK, website and Demo versions, simulates registry responses and checks release order, verifies Demo API sync (`sync-demo-api.mjs`), checks Web JS syntax & ASCII-only source, runs Rust workspace tests (full + headless), JS/Python/Android unit tests, Android API 21 lint, No-Op tests/lint/release compile, Android Demo builds, and Swift tests plus `python3 tools/check/paired-ios.py --loopback` on macOS. | Swift tests and `--loopback` pairing run on macOS only. Package installation checks and physical phone tests run separately. |
| **`make check-files`** (`Makefile`) | Runs `make check-browser`, two-phone Android File Lab transfers (`file-devices.mjs --singleton`), Android connection policy (`connection-policy.mjs --pair`), and iPhone verified file + link/policy suites (`file-iphone.mjs`). | Requires pre-installed File Lab APKs, Debug iPhone Demo, and `IPHONE`, `IOS_BUNDLE_ID`, and `FILE_HOST`. |
| **`make check-file-large-android`** (`Makefile`) | Builds the release Hub and runs a 10 GiB round-trip transfer (`large-file-android.mjs --round-trip --interrupt-wifi`) to one wired Android File Lab over USB + Wi-Fi, interrupting and restoring Wi-Fi mid-download and verifying full SHA-256 on both ends. | Requires `ANDROID_SERIAL`, `FILE_HOST`, current File Lab APK, and 11+ GiB free disk space on both host and phone. |
| **`make check-release`** (`Makefile`) | Runs `make check`, builds iOS Demo for simulator (`make ios-sim`), runs `tools/release/release-local.sh --verify-only`, then runs Chrome (`e2e-browser.mjs`) and the three-phone matrix (`device-matrix.mjs --release`). | `INSTALL=1` updates **Android APKs only** — iPhone must be built and launched from Xcode beforehand. `UNPLUG=1` is required to run the manual physical iPhone unplug/reconnect check. |
| **`tools/release/release-local.sh`** | Verifies SDK, Demo, website and installation example versions against `VERSION`, checks six SDK source trees for demo references, inspects Android `.aar`/`.pom` (`ConnektInitProvider`, `<uses-permission>`, `libconnekt_rename.so` absence in no-op, `kotlinx-coroutines-android`), smoke-tests headless Hub, tests the Web Client, Node.js Hub and host runtime from a temporary registry, and checks an offline Python install plus (on macOS) an external SwiftPM consumer (`ConnektClient` + `ConnektClientNoOp`). | External Rust, Android, and Swift (macOS) consumer checks do not exercise physical phones. |
| **CI (`.github/workflows/ci.yml`) & Tag Release (`.github/workflows/release.yml`)** | Hosted runners test the SDKs, run `paired-ios.py --loopback` on macOS, build the iOS Demo for the simulator, exercise the Web Demo in Chrome, and check the website. Before any upload, the tag release checks the version, tests the Rust crate and both Android SDKs in external projects, tests Swift, builds Hub archives and APKs, checks npm selection on four targets, and tests the Linux wheel offline. Only after npm confirms all six packages can PyPI, Maven Central, crates.io, and GitHub Releases proceed. | The npm checks run the Linux Hub and simulate installation on the other platforms. SwiftPM can resolve a pushed tag immediately. Hosted CI has no access to physical phones. |
| **Docs deploy (`.github/workflows/docs.yml`)** | Deploys the verified release site from `main` after a successful release. Later updates must match the latest published version. | `make docs-build RELEASE=1` checks navigation, links, assets, and JavaScript, Python, and JSON syntax. It does not compile native SDK examples. |

## Check embedded browsers

If your app uses [Android WebView or WKWebView](./storage-and-webviews.md#webviews), test it inside the host app. Verify both `file.saveAsBlob({ maxBytes })` (and OPFS `file.save()` where supported), deny or cancel a picker, try a file above `maxBytes`, and reopen the app to check storage. Verify the sender sees the correct receipt or error in each case. The desktop Chrome check covers a different runtime.

## Prepare the phones

1. Use a Mac with Xcode, Rust, Node.js 22.13+, Python 3.9+, JDK 17, the Android SDK, ADB, and Chrome (set `CHROME` to a custom executable path if needed). Leave ADB running.
2. Stop any other running Hub, then verify that neither Android test reverse port (**`tcp:19527`** nor **`tcp:29527`**) is occupied on either phone:
   ```bash
   adb devices -l
   adb -s <serial> reverse --list
   ```
   The device matrix checks for existing USB data and pairing mappings on ports 19527 and 29527. If any are in use, stop the Hub that owns them before running the test.
3. Connect two unlocked Android phones with USB debugging enabled. `INSTALL=1` builds and installs both debug demos (`appA` and `appB`) on each phone; omitting it checks that the installed APKs match local builds. Disconnect extra ADB targets (including emulators and wireless ADB). Set `ANDROIDS=serial1,serial2` to control test order.
4. Build and launch this checkout's Demo on a paired iPhone using Xcode. Keep the phone unlocked, the app in front, and its USB cable connected (set `IOS_BUNDLE=com.example.myapp` for a custom bundle ID). The script verifies the SDK version and pulls back a 3 MiB test file via `xcrun devicectl`; it cannot tell two iOS builds with the same version apart.
5. Put the Mac and all phones on the same trusted local network and allow Local Network access so the Hub reaches phones over USB and phones reach the Mac over Wi-Fi.

The matrix script selects phones by USB serial and installed Demo (identical models are fine). During the multi-device run, keep `appA` in front on the first Android phone and `appB` on the second.

| Command | What it covers |
| :--- | :--- |
| `make check` | Automated suites without phones (Swift tests + `paired-ios.py --loopback` run on macOS). |
| `make check-files` | Chrome, two Android File Labs, connection policy, and iPhone verified file suites. |
| `make check-file-large-android` | 10 GiB USB + Wi-Fi round-trip on one Android File Lab with mid-download Wi-Fi interruption. |
| `make check-pairing` | USB pairing, wireless reconnection, restart, and revocation on two Android File Labs. |
| `make e2e` | Quick check of one Android device (cross-app relay skipped if only one app is present). |
| `make e2e-matrix` | Repeat the phone matrix against the debug Hub (build APKs first with `make check`). |
| `make check-release` | Automated suites, iOS simulator build, `--verify-only` package checks, Chrome, and the full phone matrix against the release Hub. |
| `make check-release INSTALL=1 UNPLUG=1` | Also reinstall Android demos and run the interactive physical iPhone unplug/reconnect test. |

## What must work

Before phones are touched, the automated suites (`make check`) and packaging verification (`release-local.sh --verify-only`) cover these gates:

| Area | What would block a release | Checked by |
| :--- | :--- | :--- |
| Discovery and startup | A stale USB reverse rule fails to recover, another app hijacks an existing session, or a failed Hub launch leaves a child process running. | `make check` |
| Load and responsiveness | A slow receiver blocks healthy devices, queued bytes exceed caps, a timed-out request is still sent later, or a large stream blocks small requests. | `make check` |
| Bad input and failures | A truncated frame, oversized payload, throwing callback, or closed socket breaks the next valid request. | `make check` |
| No-Op & demo sync | Exercised Android/Swift No-Op contract tests fail, Android release build breaks, or Demo API reference snippets diverge. | `make check` |
| Version alignment & packages | Any SDK version disagrees with `VERSION`, demo strings leak into SDK trees, headless Hub checks fail, Android `.aar`/`.pom` is incomplete, or isolated Swift (macOS)/npm/Python smoke tests fail. | `release-local.sh --verify-only` / `release.yml` |

### Combined scenarios

| Failure to catch | How the test detects it | Where it runs |
| :--- | :--- | :--- |
| Two Hubs share data | Start two Hubs and mix local and foreign recipients. Only the intended app receives messages, requests, and files. Switch Hubs with the same `app_id` and reuse IDs to catch late replies. | Automated (`make check`) |
| A connection pretends to be another client | Claim reserved names, impersonate USB over Wi-Fi, answer another client's request, or tamper with/cancel its stream. Verify original transfers and valid replies still succeed. | Automated (`make check`) |
| A wrong Hub takes over | Send a handshake for another device, claim resume on a different Hub, or deliver a stale USB reply after restart. Verify real restarts and fresh connections still work. | Automated (`make check`) |
| Control client talks to the wrong app | Send messages/requests before confirming `app_id`, then supply a wrong `app_id` or malformed peer list. Verify no handlers run and no subscriptions are sent. | Automated (`make check`) |
| A reply reaches the wrong caller | Four participants send 12 requests on the same channel; replies return in reverse order and must match caller, receiver, and payload. | Automated (`make check`) |
| A message leaks or arrives twice | Three senders use overlapping groups, duplicate IDs, self ID, and an offline target. Each inbox and filtered PC listener must receive the exact expected messages. | Automated (`make check`) |
| One stalled/reconnecting peer breaks another | Stream a file to multiple devices while one disconnects repeatedly. The healthy device must keep answering requests and receive every chunk once. | Automated & phones |
| A new session receives an old command/reply/file | Two peers reuse request/stream IDs while one resumes and the other restarts. Old work must stay with the original session. | Automated (`make check`) |
| Canceled or timed-out requests run after reconnect | Android and iOS cancel some requests during an outage, resume another, and receive late replies. Only the surviving request receives its result. | Automated (`make check`) |
| A partial file replaces a good file | Interrupt a receive, restart, and reuse the stream ID. Verify the original file, cleanup, and new content. | Automated (`make check`) |
| Shutdown leaves work stuck | Stop the Hub with live/suspended requests and a shared stream. Both senders and readers must finish or fail within test deadlines. | Automated (`make check`) |
| SDKs disagree on bytes or metadata | Python streams binary data to a Web Client and receives it back while the Client makes a nested request before replying. | Automated (`make check`) |
| Reopening a browser tab revives an old transfer | Launch `/m` in two temporary Chrome profiles; close and reopen one mid-transfer. Verify `device_id` persists, `peer_id` changes, only the uninterrupted tab confirms the file, and both handle new requests. | Chrome (`e2e-browser.mjs`) |
| A file lands in the wrong place | Exercise `save`, `saveTo`, `saveAs`, and `saveAsBlob` in Chrome. Check name collisions, cleanup after cancellation, and the bytes sent back to the Hub. | Chrome (`e2e-browser.mjs`) |
| Receiver reports success for a failed transfer | On both Android apps across both phones, exercise rejection, truncation, delayed refusal, bad checksums, and missing receipts. Missing receipts must remain unconfirmed. | Phones (`device-matrix.mjs`) |
| All links go down | Disable LAN on the test Hub. Queue a request during a short outage and verify recovery; then wait past expiry and verify the old transfer fails while a new request succeeds. | Phones (`device-matrix.mjs`) |
| USB/Wi-Fi switching damages a transfer | Send one 8 MiB file to both Android phones while interrupting each USB link in turn, then both together, then restoring one by one. Verify all 12 request directions and one valid receipt per phone. | Phones (`device-matrix.mjs`) |
| Multipath + Wi-Fi interruption corrupts a large file | Send a 10 GiB file to Android File Lab and upload it back while cutting and restoring Wi-Fi mid-download; confirm both USB and LAN bytes transferred and full SHA-256 matches. | Phone (`make check-file-large-android`) |
| iPhone treats a canceled file as complete | Cancel after all bytes reach the temp file. Verify no finished file appears and the temp file is removed. | Phones (`device-matrix.mjs`) |
| Sender finishes but iPhone stores wrong bytes | Pull the 3 MiB file back via `xcrun devicectl` and compare its SHA-256 with the original. | Phones (`device-matrix.mjs`) |

App IDs separate groups; they are public and do not prove identity. These checks assume a trusted local network. See the [security model](https://github.com/K0ST/Connekt/blob/main/.github/SECURITY.md).

The automated phone run interrupts only the test Hub's temporary USB forwarding rules and leaves the system ADB server running. With `UNPLUG=1`, wait for **UNPLUG** before pulling the iPhone cable and **RECONNECT** before plugging it back in. Each successful run leaves a 3 MiB file in the iPhone Demo's temporary storage until iOS clears it.

## Deciding whether to release

A missing phone, missing Android app, version mismatch, failed check, or skipped Android relay stops `make check-release`. Keep failing logs with the candidate commit and device models; after fixing, repeat the failing case and rerun the full command.

**Stop the release** for a crash, data loss or corruption, misdelivery, an old command running in a new session, or communication that stays broken after returning an app to the foreground. Record any skipped environment-dependent check as untested until run.

For changes touching USB, discovery, session recovery, or file handling, include `UNPLUG=1` and check affected manual paths:

- Background and lock the app on a supported older Android phone, return to foreground, and verify a fresh request and file transfer.
- Run a long multipath transfer (`make check-file-large-android`) or throttled/changing network transfer alongside small requests; check responsiveness, memory growth, and final checksum.
- For [storage changes](./storage-and-webviews.md), test low disk space, denied access, exFAT/removable volumes, and any system picker or WebView your app uses. Confirm incomplete files are never marked saved.
- For Web UI or mobile UI changes, test `/` and `/m` in a real browser and verify recipient selection and displayed outcomes.

Passing these checks covers the scenarios above; it cannot rule out every failure on other devices, networks, or OS versions.
