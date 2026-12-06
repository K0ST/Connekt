# Release checks

Run `make check` for the automated suites without phones. For a full release check, run the following from the checkout you plan to tag. Allow it to finish before starting another Hub.

```bash
make check-release INSTALL=1
```

This runs the automated suites, builds the iOS Demo for the simulator, packages the SDKs in a temporary directory, and tests the release Hub with Chrome and three phones. It leaves your staged packages and local Maven repository alone. It does not publish anything.

## Prepare the phones

1. Use a Mac with Xcode, Rust, Node.js 22.13+, Python 3.9+, JDK 17, the Android SDK, ADB and Chrome. For a custom Chrome or Chromium install, set `CHROME` to the executable path. Stop any other Hub that owns the phones' USB connections. Leave ADB running.
2. Connect two unlocked Android phones with USB debugging enabled. `INSTALL=1` updates both debug demos on each phone. Omit it to check that the installed APKs match the local builds. The Hub sets up USB forwarding for every online ADB target. Disconnect extra targets, including emulators and wireless ADB, before starting. To choose the order, set `ANDROIDS=serial1,serial2` using the serials in `adb devices -l`.
3. Build and launch this checkout's Demo on a paired iPhone using Xcode. Keep the phone unlocked, the app in front and its USB cable connected. If you use a custom bundle ID, set `IOS_BUNDLE=com.example.myapp`. The checker verifies the SDK version and reads a test file back from this app. It cannot tell two iOS builds with the same version apart.
4. Put the Mac and all phones on the same local network. Allow local network access. The Hub needs to reach the phones over USB, and the phones need to reach the Mac over Wi-Fi.

The script selects phones by their current USB serial and installed Demo. Models and display names may be identical. It launches each Android demo and waits for it to connect before opening the second one. During the multi-device test, keep A in front on the first phone and B on the second. The Web peer uses the real browser SDK in Node.js.

| Command | What it covers |
| --- | --- |
| `make check` | Automated tests without phones. Swift runs on macOS. |
| `make e2e` | Quick check of an Android device. With one app, cross-app relay can be skipped. |
| `make e2e-matrix` | Repeat the phone tests against the debug Hub. Build the APKs first with `make check`. |
| `make check-release` | Automated tests, local package verification, Chrome and the full phone suite against the release Hub. |
| `make check-release INSTALL=1 UNPLUG=1` | Also update the Android apps and perform a real iPhone unplug and reconnect. |

## What must work

The automated suites also cover the following failures before the phones are used.

| Area | What would block a release |
| --- | --- |
| Discovery and startup | A missing USB forwarding rule cannot recover, another app can take over an existing session, or a failed Hub launch leaves a child process running. |
| Load and responsiveness | A slow receiver blocks other devices, queued data exceeds its limit, a timed-out message is sent later, or a large transfer prevents small requests from finishing. |
| Bad input and failures | A truncated message, oversized payload, failed callback or closed socket breaks the next valid request. |
| Developer setup | The Android or Swift no-op SDK no longer provides the same API, the demo snippets disagree, or a version in a package or connection handshake differs from `VERSION`. |
| Packages | The full or headless Hub fails its checks, the Android package is incomplete, or a standalone Swift, JavaScript or Python project cannot use the candidate SDK. |

### Combined scenarios

| Failure to catch | How the test detects it | Where it runs |
| --- | --- | --- |
| Two Hubs share data | Start two Hubs and mix local and foreign recipients. Only the intended app receives the messages, requests and files. Switch between Hubs with the same app ID and reuse request and file numbers to catch late replies. | Automated |
| A connection pretends to be another client | Try to claim a reserved name, impersonate USB over Wi-Fi, answer another client's request, modify its file or cancel it. Check that the original transfer and legitimate replies still work. | Automated |
| A wrong Hub takes over | Send a handshake for another device, claim to resume on a different Hub or deliver an old USB reply after restart. A real restart and a fresh connection must still work. | Automated |
| The control client talks to the wrong app | Send messages and requests before confirming the app ID, then supply the wrong ID or a malformed device list. Check that no handlers run and no subscriptions are sent. | Automated |
| A reply reaches the wrong caller | Four participants send 12 requests on the same channel. The test returns replies in reverse order and matches the caller, receiver and content. | Automated |
| A message leaks to the wrong app or arrives twice | Three senders use overlapping groups, duplicate IDs, their own ID and an offline recipient. Each inbox and a filtered PC listener must receive the exact expected messages. | Automated |
| One stalled or reconnecting device breaks another | A file goes to multiple devices while one loses connections repeatedly. The healthy device must still answer and receive each chunk exactly once. | Automated and phones |
| A new session receives an old command, reply or file | Two peers reuse request or stream numbers. One resumes and the other restarts. Old work must stay with the original session. | Automated |
| Canceled or timed-out requests run after reconnect | Android and iOS cancel some requests during an outage, resume another and receive late replies. The surviving request must get its own result. | Automated |
| A partial file replaces a good file | Interrupt a receive, restart and reuse the stream ID. Verify the original file, cleanup and new content. | Automated |
| A shutdown leaves work stuck | Stop the Hub with live and suspended requests and a shared transfer. Both senders and readers must finish or fail within the test deadlines. | Automated |
| SDKs disagree on bytes or metadata | Python streams binary data to a Web peer and receives it back. The peer makes a nested request before replying to the original call. | Automated |
| Reopening a browser tab revives an old transfer | Launch `/m` in two temporary Chrome profiles. Close and reopen one during a shared transfer. Check its device ID persists, its connection ID changes and only the uninterrupted browser confirms the file. Both must handle new requests. | Chrome |
| A receiver reports success for a failed transfer | On both apps on both Android phones, exercise rejection, truncation, delayed refusal, bad checksums and missing receipts. An absent receipt must remain unconfirmed. | Phones |
| All links go down | Disable LAN on the test Hub. During a short outage, queue a request and keep a second phone active. After recovery check both files. On a second outage, wait for expiry and verify that the old transfer fails and a new request works. | Phones |
| USB and Wi-Fi switching damages a transfer | Send one 8 MiB file to both Android phones. Interrupt each USB link in turn, then both together. Restore them one at a time. Check both ends of each link, all 12 request directions during each outage and one correct receipt per phone. | Phones |
| The iPhone treats a canceled file as complete | Cancel after all bytes reach the temporary file. Verify no finished file appears and the temporary copy is removed. | Phones |
| The sender finishes but the iPhone stores the wrong file | Copy the 3 MiB file back with Xcode and compare its SHA-256 with the original. | Phones |

App IDs separate groups. They are public and do not prove identity. These checks assume a trusted local network. A peer that knows all the expected identifiers can impersonate a participant. See the [security model](https://github.com/K0ST/Connekt/blob/main/SECURITY.md).

The automated phone run interrupts only the test Hub's USB connections using temporary forwarding rules. It leaves the system ADB server running. With `UNPLUG=1`, wait for **UNPLUG** before removing the iPhone cable. Wait for **RECONNECT** before inserting it again. The test checks that macOS lost and regained the device, that the app switched to Wi-Fi and back to USB during one transfer, and that the final file matches. It does not trace the route of individual bytes. Each successful run leaves a 3 MiB file in the iPhone Demo’s temporary storage until iOS clears it.

## Deciding whether to release

A missing phone, a missing Android app, an incorrect version, a failed check or a skipped Android relay stops the release command. Keep the failing output with the candidate commit and device models. After a fix, repeat the failing case and run the whole release command again. GitHub Actions runs the automated suites. It cannot verify your physical devices.

**Stop the release** for a crash, data loss or corruption, misdelivery, an old command running in a new session, or communication that stays broken after the app returns to the foreground. If the environment prevented a test from running, record it as untested until you can run it.

For changes to USB, discovery, session recovery or file handling, include the physical unplug run. Also check the affected paths manually when a change involves these conditions.

- On a supported older phone, background and lock the app, then return to the foreground. Verify a new request and file. Some Android versions freeze background processes.
- On a throttled or changing network, run a long transfer while sending small requests. Check responsiveness, memory growth and the final file.
- For file storage changes, test low disk space and access denied. Confirm that an incomplete file is never presented as a success.
- For browser or app UI changes, open both `/` and `/m` in a real browser. Try the controls and verify the selected recipient and the displayed result.

Passing these checks covers the cases above. It cannot rule out every failure on other devices, networks or OS versions.
