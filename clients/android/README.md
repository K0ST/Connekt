# Connekt Android Client SDK

Connect an Android 5.0+ (API 21+) app to a Connekt Hub over USB (ADB or Android USB Accessory) and encrypted paired Wi-Fi.

## Install

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra:connekt-client:0.4.0")
    releaseImplementation("dev.mobra:connekt-client-no-op:0.4.0")
}
```

Use `dev.mobra:connekt-client-no-op:0.4.0` in release builds to keep the same API calls with zero networking or native libraries. See [No-op release builds](https://connekt.mobra.dev/guide/no-op).

## Quick start

1. Start a [Node.js](https://connekt.mobra.dev/sdks/typescript) or [Python](https://connekt.mobra.dev/sdks/python#start-and-stop-a-hub) Hub with an `echo` request handler.
2. Connect the phone over USB (ADB debugging or AOA accessory mode) and launch your app. The SDK initializes and connects automatically.
3. When `ConnektClient.isConnected` is `true`, call `pingComputer()`:

```kotlin
import dev.mobra.connekt.ConnektClient

fun pingComputer() {
    ConnektClient.channel("echo").requestAsync(
        "ping",
        onSuccess = { println(it.text) },
        onError = { println("Request failed: ${it.message}") }
    )
}
```

For multiple clients in one process, assign each a stable routing name with `ConnektClient.createNamed(context, "preview")` and `ConnektClient.createNamed(context, "editor")`. Reuse the same name across restarts; the default singleton keeps its own address.

See the [Android guide](https://connekt.mobra.dev/sdks/android) for messaging, RPC requests, streams, and file transfers.

## USB (ADB & AOA), Wi-Fi pairing and connection policy

- **USB (ADB and AOA)**: Both ADB and Android USB Accessory (AOA) work out of the box (`UsbMode.AUTO`) using the zero-config default `UsbAccessoryIdentity`. Customize AOA identity or restrict USB mode inside `ConnektClient.init(this) { usb { mode = UsbMode.AOA } }`, and prompt for accessory permission after a user tap with `ConnektClient.transports.requestUsbAccessoryPermission()`. See [Android USB (ADB & AOA)](https://connekt.mobra.dev/guide/android-usb).
- **Automatic USB-to-Wi-Fi pairing**: The SDK and Hub exchange pinned-TLS credentials automatically on their first wired USB connection. When both are on the same local network, the app reconnects over encrypted Wi-Fi after unplugging or restarting.
- **Wireless pairing (no cable required)**: Discover Hubs on the local network with `ConnektClient.discoverHubs()`, then pair via QR URI or 6-digit code with `ConnektClient.pairWithCode(codeOrQr)`, or request Hub approval with `ConnektClient.requestPairing(hub, onVerificationCode = { sas -> ... })`. Manage saved Hubs with `ConnektClient.transports.pairedHubIds()` and `ConnektClient.transports.forgetHub(hubId)`. See [USB and wireless pairing](https://connekt.mobra.dev/guide/architecture#usb-pairing).

Configure transport preference and observe live path metrics in `Application.onCreate()`:

```kotlin
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.Transport

ConnektClient.init(this) {
    transports = listOf(Transport.LAN, Transport.USB)
}

val sub = ConnektClient.onConnectionChanged { info ->
    println("${info.status} active=${info.active} standby=${info.standby} reason=${info.reason}")
    for (path in info.paths) {
        println("  ${path.transport} (${path.group}) healthy=${path.healthy} rtt=${path.rttMs}ms")
    }
}
```

- Use `transports = listOf(Transport.USB)` for verified wired USB only, `listOf(Transport.LAN)` for LAN only, or list both in priority order. Only paths allowed by both Hub and Client can carry data; Hub preference takes precedence, then Client preference, then USB. Wireless ADB never qualifies as wired USB (`USB_NOT_VERIFIED`).
- For an explicitly addressed or unpaired LAN Hub, set `pairing { mode = PairingMode.OPTIONAL }` (and optionally `lan { url = "ws://..." }`). Paired Hubs still connect over pinned TLS; a `ws://` URL carries plaintext.
- Apps targeting Android 17 (API 37) or later should declare and request `android.permission.ACCESS_LOCAL_NETWORK` before using Wi-Fi. While permission is missing, `connection.reason` reports `LOCAL_NETWORK_PERMISSION_REQUIRED` and USB remains available. See [Android local network permissions](https://developer.android.com/privacy-and-security/local-network-permission).
- `ConnectionInfo.status` is `connected`, `recovering`, or `disconnected`; `active` and `standby` report transport names (`adb`, `aoa`, `lan`); `paths` exposes per-path RTT, jitter, throughput, and queued bytes. See [Multipath and failover](https://connekt.mobra.dev/guide/architecture#multipath-and-failover).

## Verified file transfers and multipath

Send and receive verified files with SHA-256 receipts, automatic USB + Wi-Fi multipath aggregation, checkpoint resume, and per-transfer rate caps:

```kotlin
import android.net.Uri
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.FileSendOptions
import dev.mobra.connekt.Target

val inbox = ConnektClient.channel("assets").onFile { file ->
    if (file.src != Target.PC || file.meta["projectId"] != "10086") {
        file.reject("Unexpected sender or project")
        return@onFile
    }
    val saved = file.save(maxBytes = 20L * 1024 * 1024)
    println("Saved ${saved.name}")
}

suspend fun uploadPhoto(photo: Uri) = ConnektClient.channel("uploads").sendFile(
    photo,
    FileSendOptions(
        meta = mapOf("projectId" to "10086", "usage" to "avatar"),
        maxBytesPerSec = 10L * 1024 * 1024, // 0 = unlimited; null inherits AdvancedConfig
    )
)
```

Send a `File` or a readable `content://` `Uri`. Use `sendFileTo(listOf(peerA, peerB), source, options)` for per-peer `FileResult` entries, or `broadcastFile(source, options)` for the Hub and all online peers. `meta` holds string keys and values up to 8 KiB of compact UTF-8 JSON; treat incoming fields as untrusted and choose local paths yourself.

Large transfers automatically aggregate active USB and paired Wi-Fi links (with dynamic join if a cable connects mid-transfer) and resume from verified checkpoints on retry. Track per-path stats and merged byte ranges via `FileProgress.byPath`, `FileProgress.segments`, and `FileProgress.resumedBytes`. See [Android file transfers](https://connekt.mobra.dev/sdks/android#send-and-receive-files), [Multipath and resume](https://connekt.mobra.dev/file-transfer#multipath-and-resume), and [Progress and segments](https://connekt.mobra.dev/file-transfer#progress-and-segments).

### Storage, atomic saves and permissions

Choose one destination inside `onFile`. Every save method accepts an optional `maxBytes` cap (enforced before transfer when size is known, and while streaming).

| Method | Returns | Destination |
| --- | --- | --- |
| `file.save()` / `file.saveAtomically()` | `File` | Private `filesDir/connekt/inbox`, with a numbered suffix on duplicates |
| `file.saveTo(directory)` / `file.saveToAtomically(directory)` | `File` | Your chosen directory, with a numbered suffix on duplicates |
| `file.saveAs(targetFile)` / `file.saveAsAtomically(targetFile)` | `File` | Your exact local path, which must be unused |
| `file.saveAs(targetUri)` | `Uri` | A writable `content://` document you select |

- **Atomic publication**: Local saves first attempt single-step exclusive publication without replacing existing files using Android's exclusive rename (`libconnekt_rename.so` on API 30+) and hard links, falling back safely on volumes that lack both. `saveAtomically()`, `saveToAtomically(directory)`, and `saveAsAtomically(file)` instead report `STORAGE_UNSUPPORTED` rather than falling back to a non-atomic copy. The full AAR bundles `libconnekt_rename.so` for `arm64-v8a`, `armeabi-v7a`, `x86`, and `x86_64` (consumers need no NDK; the no-op AAR includes no native code).
- **Checkpoint locking**: Resumable receives coordinate through an empty `.connekt-checkpoint-lock-v1` file per local destination directory. Leave this lock file in place while the directory is active; concurrent attempts for the same checkpoint return `QUEUE_FULL` and can retry once released.
- **External documents and WebViews**: Private app storage requires no storage permission. To save outside app storage, launch the [Android document picker](https://developer.android.com/training/data-storage/shared/documents-files) (`OpenDocument` / `CreateDocument`) before the transfer and keep the URI grant valid until completion. In a WebView, keep pickers and native inbox operations in Kotlin and expose only approved actions to trusted origins. See [Storage, permissions and WebViews](https://connekt.mobra.dev/guide/storage-and-webviews).
- **Results and cancellation**: Keep the source readable and unchanged until sending completes. Storage failures report `PERMISSION_DENIED`, `INSUFFICIENT_STORAGE`, `DESTINATION_UNAVAILABLE`, or `STORAGE_UNSUPPORTED` in `ConnektException.code` (or `result.error?.code`). The no-op artifact reports `PEER_OFFLINE`. Call `progress.cancel()` to cancel a single recipient while queued or transferring (progress callbacks run on a worker thread), cancel the sending coroutine to stop all recipients, or call `inbox.cancel()` to stop receiving.

## Custom transports

Implement `StreamTransportClient` to provide a custom ordered byte-stream link (such as Bluetooth or a proprietary radio), and optionally set `physicalGroup` (1-64 ASCII chars matching `[A-Za-z0-9._-]`) so multipath scheduling groups links sharing the same physical bottleneck:

```kotlin
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.StreamConnection
import dev.mobra.connekt.transport.StreamTransportClient

class CustomRadioTransport : StreamTransportClient {
    override val kind: TransportKind = TransportKind("bluetooth")
    override val physicalGroup: String = "radio-a"
    override suspend fun connect(): StreamConnection = TODO("Open reliable byte stream")
}

ConnektClient.init(context, extraTransports = listOf(CustomRadioTransport()))
```

You can also register or replace transports at runtime with `ConnektClient.transports.register(transport)`.
