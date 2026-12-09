# Android Client SDK (Kotlin)

Your Android 5.0+ (API 21+) app is a Client. It connects over USB to a Hub created by your desktop app, automatically pairs for encrypted Wi-Fi on its first wired connection, and also supports wireless pairing without a cable.

## Install

Add the SDK to your app module. Debug builds connect automatically. The [no-op SDK](/guide/no-op) keeps the same calls in release builds without starting a connection.

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra:connekt-client:0.4.0")
    releaseImplementation("dev.mobra:connekt-client-no-op:0.4.0")
}
```

In Kotlin, import `dev.mobra.connekt.ConnektClient`. In Java, use `dev.mobra.connekt.Connekt` for static calls such as `Connekt.channel("echo")`. Both share the same default connection.

## Get your first reply

1. Run one Hub on your computer. The [Node.js](/sdks/typescript#create-a-hub), [Python](/sdks/python#start-and-stop-a-hub) and [Rust](/sdks/rust#connect-phones-over-usb) examples all answer requests on `echo`.
2. Enable USB debugging on your phone, plug it in and accept the debugging prompt (or use [Android USB accessory mode](#android-usb-accessory-mode) with debugging off).
3. Launch your debug build. When `ConnektClient.isConnected` is `true`, call `pingComputer()` from a button.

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

Look for `ping` in Logcat. If the app never connects, check that `adb devices` lists the phone as `device`. For `NO_HANDLER`, check that the Hub registered a handler on `echo`.

## Requests (RPC)

Use `request` for the computer and `requestTo` for a specific app or browser tab. In a coroutine, wait for the reply directly:

```kotlin
val echo = ConnektClient.channel("echo")

suspend fun pingComputerAndWait() = echo.request("ping").text

suspend fun pingPeer(peerId: String) =
    echo.requestTo(peerId, "ping", timeoutMs = 3_000).text

fun pingAsync(peerId: String) {
    echo.requestToAsync(
        peerId, "ping",
        onSuccess = { println(it.text) },
        onError = { println("Request failed: ${it.message}") }
    )
}
```

To **answer** requests in your Android app, register a handler once after startup. Keep the subscription and call `cancel()` when you stop listening.

```kotlin
val replies = ConnektClient.channel("echo").onRequest { it.payload }
```

## Messages

Use `ConnektClient.state` (or `ConnektClient.onConnectionChanged`) to observe the connection and `ConnektClient.peers` to list other apps and browser tabs.

```kotlin
val readyPeers = ConnektClient.peers.value.filter {
    it.peerId != ConnektClient.peerId && it.transports.isNotEmpty()
}

val chat = ConnektClient.channel("chat")
val messages = chat.onMessage { println("${it.src}: ${it.text}") }

suspend fun sendExamples(peerId: String) {
    chat.send("hello computer")
    chat.sendTo(peerId, "hello app")
    chat.broadcast("hello everyone")
}
```

For a quick non-suspending update, `chat.post("ready")` returns immediately (`true` means accepted). Use a request when you need a reply. `Payload` exposes `.text`, `.bytes`, `.jsonObject()`, `.jsonArray()`, and `Payload.EMPTY`.

## Send and receive files

Verified file transfers negotiate acceptance up front, aggregate healthy USB and Wi-Fi links automatically for files >= 2 MiB (including dynamic USB hot-plug join), resume interrupted transfers >= 256 KiB via checkpoints, and confirm SHA-256 integrity before publishing. See [File transfers](../file-transfer.md).

### Receive a file

Register one handler on `assets` before the [Hub sends a poster](../file-transfer.md#send-a-file-to-two-phones). This example checks `file.src`, `file.channel`, and `file.meta`, and caps each file at 20 MiB:

```kotlin
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.FileProgress
import dev.mobra.connekt.Target
import java.io.File

val inbox = ConnektClient.channel("assets").onFile { file ->
    if (file.src != Target.PC || file.meta["projectId"] != "10086") {
        file.reject("Unexpected sender or project")
        return@onFile
    }
    val poster: File = file.save(
        maxBytes = 20L * 1024 * 1024,
        onProgress = { p ->
            if (p.stage == FileProgress.STAGE_SENDING) {
                println("[${file.channel}] ${p.bytes}/${p.totalBytes}")
            }
        }
    )
    println("Saved " + poster.name)
}
```

Call one save method or `file.reject()` inside the handler. Call `inbox.cancel()` when you stop listening. Treat `file.name`, `file.mime`, and `file.meta` as untrusted input.

| Method | Result | If the name is taken |
| --- | --- | --- |
| `file.save()` | A `File` in `filesDir/connekt/inbox` | Adds a numbered suffix (`poster (1).png`) |
| `file.saveTo(File(filesDir, "posters"))` | A `File` in your directory | Adds a numbered suffix |
| `file.saveAs(File(filesDir, "cover.png"))` | The exact `File` you chose | Fails and preserves the original |
| `file.saveAs(uri)` | The writable `content://` document's `Uri` | Can replace its contents |
| `saveAtomically()` / `saveToAtomically(dir)` / `saveAsAtomically(target)` | Same destinations, requiring one-step atomic no-clobber publication via bundled `libconnekt_rename.so` (`renameat2(RENAME_NOREPLACE)`) or hard link | Same naming rules; fails with `STORAGE_UNSUPPORTED` if atomic no-clobber publication is unavailable on that filesystem |

All save methods accept optional `maxBytes` and `onProgress`. The SDK rejects a known oversize file before transfer and stops unknown-size streams before writing past `maxBytes`.

### Send a file

Call these functions from a coroutine. Pass a `File` or a readable `content://` `Uri`. Use `FileSendOptions` to set metadata, a per-transfer `maxBytesPerSec` cap (when `null`, inherits `advanced.maxTransferBytesPerSec`; `0L` disables rate limiting), timeout, and `onProgress`:

```kotlin
import android.net.Uri
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.FileResult
import dev.mobra.connekt.FileSendOptions
import java.io.File

suspend fun uploadPhoto(photo: Uri) = ConnektClient.channel("uploads").sendFile(
    photo,
    FileSendOptions(
        meta = mapOf("projectId" to "10086", "usage" to "avatar"),
        maxBytesPerSec = 10L * 1024 * 1024,
    )
)

suspend fun sharePoster(poster: File, peerIds: List<String>) {
    val results = ConnektClient.channel("assets").sendFileTo(
        peerIds,
        poster,
        FileSendOptions(meta = mapOf("projectId" to "10086"))
    )
    results.forEach { res ->
        if (res.status == FileResult.STATUS_SAVED) println("${res.peerId}: ${res.receipt?.sha256}")
        else println("${res.peerId}: ${res.status} (${res.error?.code})")
    }
}
```

Companion constants are available on `FileProgress` (`STAGE_QUEUED`, `STAGE_SENDING`, `STAGE_CONFIRMING`, `STAGE_SAVED`), `FileResult` (`STATUS_SAVED`, `STATUS_REJECTED`, `STATUS_CANCELLED`, `STATUS_FAILED`, `STATUS_UNCONFIRMED`), and `ConnectionInfo` (`STATUS_CONNECTED`, `STATUS_RECOVERING`, `STATUS_DISCONNECTED`).

Keep the source readable and unchanged until the call finishes. A single send returns a `FileReceipt` with the final name, size and SHA-256 digest. A group reports each recipient independently. In `onProgress`, call `progress.cancel()` to stop just one recipient; cancelling the sending coroutine stops the group.

### Save to a document

[Private app storage](https://developer.android.com/training/data-storage/app-specific) needs no storage permission and is removed on uninstall. For a document the user wants to keep, open the [Android system picker](https://developer.android.com/training/data-storage/shared/documents-files) with `OpenDocument` (readable source) or `CreateDocument` (writable destination), and keep the URI grant valid through the transfer.

Add these members to an AndroidX `ComponentActivity`. Call `listenForExport()` once in `onCreate()` and cancel the subscription in `onDestroy()`. Launch `createDocument.launch("report.pdf")` **before** the Hub sends on `exports`:

```kotlin
private val destination = java.util.concurrent.atomic.AtomicReference<android.net.Uri?>(null)
private val createDocument = registerForActivityResult(
    androidx.activity.result.contract.ActivityResultContracts.CreateDocument("application/pdf")
) { uri -> destination.set(uri) }

private fun listenForExport() = ConnektClient.channel("exports").onFile { file ->
    if (file.src != Target.PC) return@onFile file.reject("Unexpected sender")
    val uri = destination.getAndSet(null)
        ?: return@onFile file.reject("Choose a document first")
    file.saveAs(uri, maxBytes = 20L * 1024 * 1024)
}
```

Connekt verifies a private copy before opening the document for writing. Allow space for both copies. Check `ConnektException.code` or `FileResult.error?.code` and [handle storage errors](../file-transfer.md#permissions-and-errors).

**Using a WebView?** The Web Client uses only browser storage (or `saveAsBlob()`) available to the page and does not inherit the Android app's private inbox or document grants. Keep native saves and picker grants in Kotlin. See [Android storage and WebViews](../guide/storage-and-webviews.md#android).

## File streams

Use `openStream` and `onStream` when you need low-latency raw byte streams (such as [live video](../guide/video-stream.md) or custom framing) rather than verified file transfers:

```kotlin
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

suspend fun uploadStream(file: File) = withContext(Dispatchers.IO) {
    val out = ConnektClient.channel("files").openStream(
        meta = mapOf("filename" to file.name)
    )
    try {
        file.inputStream().use { out.writeFrom(it) }
        out.close()
    } catch (e: Throwable) {
        out.abort("Upload failed")
        throw e
    }
}
```

```kotlin
fun receiveStream(target: File) =
    ConnektClient.channel("files").onStream { stream ->
        withContext(Dispatchers.IO) {
            val dir = target.absoluteFile.parentFile
            val part = File.createTempFile("rx-", ".part", dir)
            try {
                part.outputStream().use { stream.readTo(it) }
                check(part.renameTo(target)) { "Could not save ${target.name}" }
            } finally {
                part.delete()
            }
        }
    }
```

## Optional Wi-Fi & wireless pairing {#optional-wi-fi}

USB and LAN are both enabled by default: the app automatically pairs on its first wired USB connection and reconnects over encrypted pinned-TLS LAN when on the same network. Apps targeting Android 17 (API 37) or later must declare and request `android.permission.ACCESS_LOCAL_NETWORK` for local network access. [USB pairing](../guide/architecture.md#usb-pairing) · [Android local network permission](https://developer.android.com/privacy-and-security/local-network-permission)

### Pair wirelessly without a USB cable

Discover LAN Hubs matching your `appId` and pair with either a QR URI / 6-digit code or an approval prompt showing a 6-digit SAS verification code:

```kotlin
import dev.mobra.connekt.ConnektClient

suspend fun pairOverWifi(qrOrSixDigitCode: String) {
    // Option A: QR payload ("connekt://pair?...") or 6-digit code
    val paired = ConnektClient.pairWithCode(qrOrSixDigitCode)
    println("Paired with Hub ${paired.hubId}")

    // Option B: Discover Hubs and request SAS approval
    val hubs = ConnektClient.discoverHubs(timeoutMs = 2_500L)
    val target = hubs.first { it.supportsApproval }
    val approved = ConnektClient.requestPairing(
        hub = target,
        onVerificationCode = { sas -> println("Confirm SAS code on desktop: $sas") }
    )
    println("Approved by Hub ${approved.hubId}")
}
```

Manage saved Hubs with `ConnektClient.transports.pairedHubIds()` and `ConnektClient.transports.forgetHub(hubId)`.

To connect on a trusted LAN without pairing, set `PairingMode.OPTIONAL` on both the Hub and Android Client:

```kotlin
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.PairingMode

ConnektClient.init(this) {
    pairing { mode = PairingMode.OPTIONAL }
}
```

Before unplugging, verify that `ConnektClient.connection.paths` (or `state`'s `allTransports`) includes both USB and LAN. See [connection recovery](/guide/architecture) and [using multiple Hubs](/control-api#separate-products).

<a id="choose-a-connection"></a>
### Connection policy {#connection-policy}

Calling `ConnektClient.init(context)` again reuses the current settings and handlers. Configure the shared client once in `Application.onCreate()`, and use `ConnektClient.create(...)` (or `createNamed(...)`) when a second configuration needs its own connection.

Import `dev.mobra.connekt.Transport` and order `transports` by preference to prefer LAN with USB backup (when the Hub allows both and sets no preference):

```kotlin
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.Transport

ConnektClient.init(this) {
    transports = listOf(Transport.LAN, Transport.USB)
    advanced {
        maxTransferBytesPerSec = 25L * 1024 * 1024 // optional default file cap
    }
}
```

Read `ConnektClient.connection` or subscribe with `ConnektClient.onConnectionChanged { info -> ... }`. `active` and `standby` list active and backup transports (`adb`, `aoa`, or `lan`), `paths` provides live per-path `PathInfo` metrics (`rttMs`, `jitterMs`, `txBytesPerSec`, `rxBytesPerSec`, `queuedBytes`), `blocked` lists excluded choices, and `reason` explains the latest transition. See [connection policy](../guide/architecture.md#connection-policy).

## Custom transports

Implement `dev.mobra.connekt.transport.StreamTransportClient` to supply an application-defined ordered byte stream (such as Bluetooth RFCOMM or a custom tunnel) and pass it via `extraTransports` to `ConnektClient.init` or `ConnektClient.create`:

- Set `override val kind = TransportKind.custom("my_link")` and optionally override `override val physicalGroup: String? = "radio-a"` (`1..64` ASCII `[A-Za-z0-9._-]`). Valid groups are mapped to `"custom:<physicalGroup>"` for multipath file scheduling so they never collide with `"usb"`, `"lan"`, or `"relay"`.
- Leave `config.transports = null` when supplying custom transports; setting an explicit `transports` list (`USB`/`LAN`) conflicts with custom transports and throws `IllegalArgumentException`.

## Android USB accessory mode

Connect a phone over USB with debugging turned off by configuring `usb` in `ConnektClient.init`:

```kotlin
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.UsbAccessoryIdentity
import dev.mobra.connekt.UsbMode

ConnektClient.init(this) {
    usb {
        mode = UsbMode.AUTO // AUTO, ADB, or AOA
        accessory = UsbAccessoryIdentity(
            manufacturer = "MyCompany",
            model = "MyApp Hub",
        )
    }
}
```

When customizing `UsbAccessoryIdentity`, also override `res/xml/connekt_usb_accessory.xml` in your app module with matching `<usb-accessory manufacturer="..." model="..." />` attributes so Android can auto-launch or prompt on USB plug-in. See [Android USB setup and examples](../guide/android-usb.md).
