# File transfers

Use a [stream](./guide/video-stream.md) when the receiver can consume bytes as they arrive, such as live video or audio. Use a file transfer when each recipient needs to inspect the offer, accept or reject it, verify the SHA-256 digest and confirm the save.

To try the homepage example, put `poster.png` in the desktop app's working directory. Connect one trusted Client and register its `assets` handler before sending. With the default `save()`, a mobile or browser Client saves to its private inbox without an app-imposed size cap. In a browser, check [storage support](./guide/storage-and-webviews.md#browsers) or use `saveAsBlob()`. On a shared network, check the sender and set a size limit. The example below does both and adds a second recipient.

## Send a file to two phones

In the Node.js Hub, choose two connected apps by their peer IDs. A single call gives you an independent outcome for each phone.

```js
const files = hub.channel("assets");
const results = await files.sendFileTo([phoneA.id, phoneB.id], "./poster.png", {
  meta: { projectId: "10086", usage: "poster" },
  onProgress({ peerId, stage, bytes, totalBytes }) {
    console.log(peerId, stage, bytes, totalBytes);
  },
});
for (const result of results) {
  if (result.status === "saved") console.log(result.peerId, result.receipt.sha256);
  else console.warn(result.peerId, result.status, result.error.message);
}
```

On Android, register the receiver before sending. This example accepts only the Hub and caps each file at 20 MiB. Keep the subscription while the screen or service is active, and call `inbox.cancel()` when it closes.

```kotlin
val inbox = ConnektClient.channel("assets").onFile { file ->
    if (file.src != Target.PC || file.meta["projectId"] != "10086") {
        file.reject("Unexpected sender or project")
        return@onFile
    }
    val poster: File = file.save(maxBytes = 20L * 1024 * 1024)
    println(poster.name)
}
```

The first phone can finish even if the second declines, disconnects or writes slowly. To retry a failed transfer, pass only that recipient's peer ID. Check an unconfirmed save on the receiving device before starting another attempt. Keep the source readable and unchanged until every required receipt arrives. A group send can read the source independently for each recipient and can send multiple copies through the same uplink.

### File IDs and names

The SDK generates a file `id` by default and a fresh `attempt` for each recipient. All recipients of a group send share the file ID. In Swift, leaving `FileSendOptions.id` as `nil` generates a fresh ID on each send, even when you reuse the options value. Read the actual ID from the receipt. If you supply an ID, use a nonblank string of at most 256 UTF-8 bytes, and use a new ID for each file you intend to save separately even when two files share a name.

Send a plain file name of at most 255 UTF-8 bytes. Avoid blank names, control characters, `/`, `\`, `:` and a final space or period. All platforms reject Windows device names such as `CON.txt` and `lpt1.pdf`. See the [full naming rules](./protocol.md#file-transfer-sequence).

## Choose where to save a file

An `IncomingFile` describes an offer before any file bytes are sent. Call one save method inside the handler or call `reject(reason)`. Returning without a decision declines the offer. Await the save to get the verified local file. The sender receives a receipt with the final name, size and SHA-256 digest while the local path stays private to the receiving device.

| Client | `save()` (private storage) | `saveTo(directory)` | `saveAs(target)` | Local result |
| --- | --- | --- | --- | --- |
| Android | `filesDir/connekt/inbox` | Directory `File` | Exact `File` or writable `content://` `Uri` | `File` or the selected `Uri` |
| iOS and macOS | `Application Support/Connekt/Inbox` | Directory `URL` | Exact file `URL` | `URL` |
| Web | Site storage (OPFS) under `connekt/inbox` | `FileSystemDirectoryHandle` | Writable `FileSystemFileHandle` | `FileSystemFileHandle` (or `Blob` via `saveAsBlob()`) |
| Desktop Hubs (Rust, Node.js, Python) | Use `saveTo` / `save_to` with a chosen directory | Writable local directory | Rust `save_as(path)` or `saveTo(..., { name })` | `FileReceipt` |

All six SDKs share the same default collision naming and atomic publication rules:

- **Unified collision naming:** The SDK creates missing private and destination folders. Existing files keep their names; when saving with `save()` or `saveTo()` without an explicit fixed name, a duplicate such as `photo.png` becomes `photo (1).png`, `photo (2).png`, and so on across all six SDKs.
- **Atomic no-clobber publication:** Verified temporary files are published atomically without replacing existing files across modern filesystems including APFS, ext4, NTFS and exFAT (using platform no-clobber rename/link primitives such as `renameat2(RENAME_NOREPLACE)`, `renameatx_np(RENAME_EXCL)`, Windows exclusive rename, and Android's bundled `libconnekt_rename.so`). On Android, use `saveAtomically()`, `saveToAtomically()` or `saveAsAtomically()` when you require one-step atomic publication and want `STORAGE_UNSUPPORTED` if the target filesystem cannot provide it.
- **Exact targets:** An exact Android `File`, Swift `URL`, Rust `save_as`, or explicit `name` in `saveTo`/`save_to` must be unused. A writable Android `content://` document URI or browser `FileSystemFileHandle` can replace existing contents, so pass only a target the user intends to replace.
- **Web `saveAsBlob()`:** On browsers and contexts without OPFS writable streams (such as Safari, Firefox, iOS WebKit, WebViews or plain HTTP LAN pages), call `const blob = await file.saveAsBlob({ maxBytes })` to receive and SHA-256-verify the file in memory and obtain a `Blob`. Always pass `maxBytes` to cap memory usage.
- **Browser coordination:** A browser directory handle lacks an exclusive create operation. When the browser supports Web Locks, the SDK coordinates name selection across same-origin tabs. Avoid concurrent edits from other programs in that directory.

`maxBytes` (`max_bytes` in Rust and Python) is an optional inclusive per-file limit in bytes. If a known size exceeds it, the SDK declines before transfer. If the size is unknown (such as an unsized Android `content://` `Uri`), the SDK stops before writing past the limit. Without this option the SDK imposes no additional size limit beyond available disk space or browser quota.

```swift
let inbox = ConnektClient.channel("assets").onFile { file in
    guard file.src == Target.pc, file.meta["projectId"] == "10086" else {
        await file.reject()
        return
    }
    let saved: URL = try await file.save(maxBytes: 20 * 1024 * 1024)
    print(saved.lastPathComponent)
}
```

```js
client.channel("assets").onFile(async file => {
  if (file.src !== "pc" || file.meta.projectId !== "10086") return file.reject();
  const handle = await file.save({ maxBytes: 20 * 1024 * 1024 });
  const image = await handle.getFile();
  console.log(image.name, image.size);
});
```

### Permissions and errors

The app chooses whom to trust and asks for access to shared destinations. Connekt never opens a picker or requests broad storage access. A private save does not add a photo to the user's library or a file to Downloads. Arrange access before the sender starts.

See the platform guides for [Android document URIs](./guide/storage-and-webviews.md#android), [Apple file access](./guide/storage-and-webviews.md#ios-and-macos), [browser storage](./guide/storage-and-webviews.md#browsers), [WebViews](./guide/storage-and-webviews.md#webviews) and [desktop filesystems](./guide/storage-and-webviews.md#desktop-hubs).

| Storage error | What to do |
| --- | --- |
| `PERMISSION_DENIED` | Ask for access or choose an app-private destination. |
| `INSUFFICIENT_STORAGE` | Free disk space or browser quota. |
| `DESTINATION_UNAVAILABLE` | Check the directory, choose an unused path or select the file again. |
| `STORAGE_UNSUPPORTED` | Choose a supported destination, secure browser context, or Web `saveAsBlob()`. |

### Application fields

Pass `meta` when sending one file, a group or a broadcast. Read `file.meta` before choosing to save. Keys and values are strings, defaulting to an empty map. The 8 KiB limit applies to the file offer's `meta` map encoded as compact UTF-8 JSON, and the entire offer request (including name, MIME type, IDs and metadata) must fit in 16 KiB of UTF-8 JSON. Treat these fields as untrusted input; they cannot override the file ID, size, name or sender. Use a JSON string inside a value if your application needs structured data.

Raw streams also accept string metadata via `openStream` and expose `stream.meta`. A stream sends bytes immediately with zero round-trips, whereas a file transfer waits for receiver acceptance and confirms integrity on completion.

## Send a file back

In the Node.js Hub, register a receiver for a trusted app. The destination directory is local, duplicates get a numbered suffix (`photo (1).png`), and an explicit `name` fails on collision.

```js
const uploads = hub.channel("uploads").onFile(file => {
  if (file.src !== phoneA.id) return file.reject("Unexpected sender");
  return file.saveTo("./inbox", { maxBytes: 20 * 1024 * 1024 });
});
```

Then send from the matching app on `uploads`. For example, if `phoneA` is a Web Client and `selectedFile` comes from a file input:

```js
const receipt = await client.channel("uploads").sendFile(selectedFile);
console.log(receipt.name, receipt.sha256);
```

### API by platform

Use the same channel name at both ends. The rows below show the source and destination types for each SDK.

| SDK | Send | Receive |
| --- | --- | --- |
| Node.js (`@connekt/hub`) | `await phone.channel("uploads").sendFile(path)` | `files.onFile(f => f.saveTo(directory))` |
| Python (`connekt-hub`) | `phone.channel("uploads").send_file(path)` | `files.on_file(lambda f: f.save_to(directory))` |
| Rust (`connekt-hub`) | `files.send_file_to(peer_id, path).await?` | `files.on_file(\|f\| async move { f.save_to("./inbox").await }).await?` |
| Android (`connekt-client`) | `files.sendFile(photo)` (`File` or readable `content://` `Uri`) | `files.onFile { it.save() }` |
| iOS / macOS (`ConnektClient`) | `try await files.sendFile(fileURL)` | `files.onFile { file in _ = try await file.save() }` |
| Web (`@connekt/client`) | `await files.sendFile(selectedFile)` (`File` or `Blob`) | `files.onFile(f => f.save())` or `f.saveAsBlob()` |

On Clients, `sendFile` sends to the Hub (`Target.PC`). On the Hub, an unbound channel uses `sendFileTo` (`send_file_to` in Python and Rust) and a client-bound channel uses `sendFile` / `send_file`. The [Android and Swift no-op products](./guide/no-op.md) expose the same methods, reporting an offline peer and writing no files.

## Multipath and resume

**Rust, Node.js, Python, Android, and iOS/macOS** all support automatic multipath aggregation and resumable transfers. Node.js (`@connekt/hub`) and Python (`connekt-hub`) automatically delegate both outbound and inbound local file transfers directly to the bundled Rust Hub sidecar over loopback, giving desktop apps full native multipath performance, auto-resume and atomic publication without piping file bytes through Node.js or Python. Web Clients and single-link peers fall back to single-stream delivery automatically.

- **Parallel USB + Wi-Fi aggregation:** When a peer has multiple healthy physical path groups (for example, wired USB and Wi-Fi LAN), files of **2 MiB or larger** automatically split into blocks (256 KiB for 1–8 MiB files, 1 MiB for 8 MiB+ files) distributed across worker streams pinned per physical group. A dynamic work-stealing scheduler feeds faster links more blocks, applies tail-end takeover so a slow path cannot stall completion, pauses a slow secondary path if it fails adaptive gain protection, and keeps Lane 0 control/RPC frames isolated from bulk file traffic.
- **Dynamic USB hot-plug join:** If a transfer starts over Wi-Fi and you plug in a USB cable (or bring up a second healthy path group) mid-transfer, the sender detects the newly available path group and immediately spawns a worker to steal remaining blocks without restarting the transfer.
- **Automatic resume with fast fingerprints and checkpoints:** For files of **256 KiB or larger** between native peers, the sender computes a deterministic fast sampling fingerprint (`fp1:<64-hex>` over file size plus the first, middle and last 64 KiB slices in under 5 ms) and includes it in the offer. As blocks land on disk, the receiver persists `.connekt-resume-<24-hex>.part` and `.connekt-resume-<24-hex>.ckresume.json` checkpoints:
  - On Rust, Node.js, Python and iOS/macOS, checkpoints live inside an SDK-owned `.connekt-file-state/` subdirectory (mode `0700` with an `owner` marker) inside the destination directory.
  - On Android, checkpoints live alongside the target (or in private staging for `content://` URI export).
  - Exclusive per-checkpoint leases prevent two concurrent receivers from corrupting the same partial file; a busy checkpoint returns `QUEUE_FULL` cleanly.
  - After an unexpected disconnect or app restart, calling `sendFile` again with the same unmodified file automatically skips completed byte ranges and still verifies the full-file SHA-256 before atomic publication.
  - Explicit cancellation (`progress.cancel()` / `AbortSignal` / task cancellation) removes partial files and checkpoints immediately. Unfinished checkpoints expire automatically after 24 hours.
- **Rate limiting:** Cap outbound throughput across all active paths per transfer with `maxBytesPerSec` (Node.js, Web, Android, Swift) or `max_bytes_per_sec` (Rust, Python) — `0` means unlimited. Android and iOS also support a session-wide default via `advanced.maxTransferBytesPerSec`, which per-transfer `FileSendOptions.maxBytesPerSec` inherits when left `null`/`nil` (or overrides when set).

## Progress and segments

Both sender `onProgress` and receiver `save`/`saveTo`/`saveAs`/`saveAsBlob` `onProgress` callbacks deliver a `FileProgress` snapshot designed for detailed transfer UIs and multi-color segmented progress bars:

| Field (JS / Android / Swift) | Field (Rust / Python / Control WS) | Type | Meaning |
| --- | --- | --- | --- |
| `peerId` | `peer_id` | string | Remote peer ID (recipient on send, sender on receive). |
| `stage` | `stage` | `"queued"` \| `"sending"` \| `"confirming"` \| `"saved"` | Lifecycle stage. `"sending"` represents active byte transfer in **both** send and receive directions. |
| `bytes` | `bytes` | integer | Total completed bytes so far (including `resumedBytes`). |
| `totalBytes` | `total_bytes` | integer or null/None | Total expected file size, or `null`/`None`/`nil` when the sender could not declare a size (for example, a streaming Android `Uri`). |
| `resumedBytes` | `resumed_bytes` | integer | Bytes skipped via a matched resume checkpoint from an earlier attempt. |
| `byPath` | `by_path` | map of `group -> PathTransferStats` | Cumulative `bytes` and live EWMA `bytesPerSec` (`bytes_per_sec`) per physical path group (such as `"usb"`, `"lan"`, `"custom:<group>"`). |
| `segments` | `segments` | array of `FileSegment` objects | Compact sorted list of merged byte intervals `[start, end)`. |

Each entry in `segments` is an object with four fields:

```json
{
  "start": 0,
  "end": 4194304,
  "transport": "usb",
  "state": "done"
}
```

- `start` / `end`: byte range `[start, end)` within the file.
- `transport`: physical path group label (`"usb"`, `"lan"`, `"resumed"`, `"single"`, or `"custom:<group>"`).
- `state`: `"resumed"` (loaded from a checkpoint), `"done"` (completed in this attempt), or `"active"` (currently in flight on a path worker). In Rust, Kotlin and Swift this is a typed `FileSegmentState` enum.

```js
await phone.channel("assets").sendFile("./build.zip", {
  maxBytesPerSec: 20 * 1024 * 1024,
  onProgress(p) {
    const usbBps = p.byPath.usb?.bytesPerSec ?? 0;
    const lanBps = p.byPath.lan?.bytesPerSec ?? 0;
    console.log(p.stage, p.bytes, "/", p.totalBytes, { usbBps, lanBps, segments: p.segments.length });
  },
});
```

## Safety and cancellation

- Receive only from trusted peers. Check who sent the offer and set a size limit. Files can carry arbitrary content, and the name, length and MIME type are supplied by the sender.
- In the progress callback, call `progress.cancel()` to stop just that recipient while queued or actively transferring. A callback can also retain the progress object and cancel that recipient later.
- Cancel an individual JavaScript send with `{ signal: controller.signal }`; a signal on a group stops outstanding targets. Use coroutine cancellation on Android, `Task` cancellation on Swift, `cancel_event` on Python and `FileSendOptions.cancellation` on Rust. Once a receiver commits a file, cancellation leaves that copy in place.
- The Hub admits up to four transfers at once (one per direction for each pair of apps, plus an optional small-file slot of <= 64 KiB when opted in on Web Clients) and queues up to 64 waiting targets. If the queue fills, handle `QUEUE_FULL` and retry later.

## What the sender can confirm

A single `sendFile` or `sendFileTo` returns a receipt on success and raises an error otherwise. The receipt contains the file ID, final name, size and SHA-256 digest. It confirms only the destination selected by the receiver; a later export has its own result.

For a group, pass a nonempty list of IDs to `sendFileTo`. The result contains one entry per distinct ID, in first-seen order. `broadcastFile` targets the other participants online when the send starts (including the Hub when a Client broadcasts). Use an explicit list for private content.

| Status | What to do |
| --- | --- |
| `saved` | Read the receipt. The receiver verified and saved its copy. |
| `rejected` | Check the receiver's decision, size limit and whether this ID was already saved. |
| `failed` | Inspect the error and fix the cause before retrying that recipient. |
| `cancelled` | Stop showing progress. A copy already saved stays on the receiver. |
| `unconfirmed` | Check the receiver's records by ID and digest before sending again. A retry may create a duplicate. |

Progress moves from `queued` to `sending`, `confirming` and `saved`. Reaching the expected byte count alone cannot confirm a save.

**If the final reply is lost**, keep the original. The receiver remembers recent results for up to 120 seconds. During that window it can repeat the receipt for the same attempt and rejects a new attempt with the same sender, channel and file ID. This protection ends when the record expires, the cache fills or the app restarts. Check an `unconfirmed` result with the recipient before resending.

For protocol implementers, see [how file transfers use requests and streams](./protocol.md#file-transfer-sequence).
