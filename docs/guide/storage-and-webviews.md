# File storage, permissions and WebViews

**Start with who needs the file.** For an in-app preview, save privately. If the user expects to find it in Files, Downloads, or Photos, plan an explicit export. A verified save confirms the full-file SHA-256 checksum before returning a receipt to the sender.

| Where the user needs it | What the receiving app does |
| --- | --- |
| Inside this native app or OPFS-capable site | Call `file.save()`. Keep the returned file reference and decide when to delete it. |
| In Safari, Firefox, WebViews, or plain HTTP LAN pages | Call `file.saveAsBlob({ maxBytes })` in `@connekt/client`. No OPFS or File System Access API is required. |
| In an accessible directory | Call `file.saveTo(directory)`. A duplicate gets a numbered suffix such as `photo (1).png`. |
| At a specific destination | Call `file.saveAs(target)` after obtaining write access. Check the replacement rules below. |
| In the system photo library or another app | Save privately, then use the platform's export or share action. Report that result separately if the sender needs it. |

The SDK never opens a picker or requests broad storage access. Obtain any grants before starting the transfer and keep them valid through the write. Check `file.src`, set a per-file `maxBytes` limit, and reject unexpected offers. Remote file names and `meta` are untrusted; never let them choose a local directory or authorize a write.

Across **all six SDKs** (Rust, Node.js, Python, Android, iOS/macOS, and Web), saving into a directory uses the same numbered collision naming (`photo (1).png`, `photo (2).png`, ...) and never clobbers an existing file.

## Android

`save()` returns a `java.io.File` under `filesDir/connekt/inbox`. Reading and writing there needs no Android storage permission. Uninstalling the app removes this private copy. USB debugging and network permissions are separate from file access. [Android app-specific storage](https://developer.android.com/training/data-storage/app-specific)

- **Atomic no-clobber publication.** The SDK stages bytes into a private temp file (or resumable checkpoint), calls `fsync`, verifies SHA-256, and publishes atomically using the bundled native JNI helper `libconnekt_rename.so` (`renameat2(..., RENAME_NOREPLACE)` on API 30+). On API 21–29 or filesystems that reject `renameat2`, it falls back to `Os.link()` (`linkat`). On volumes supporting neither (such as external exFAT or SD-card mounts), it falls back safely to an exclusive `O_CREAT | O_EXCL` copy-and-verify (`fsync` plus device/inode verification) without clobbering existing files.
- **App directories and exact paths.** Pass an app-owned directory `File` to `saveTo()`. Pass an exact unused path `File` to `saveAs()`; an existing file at that path causes a failure rather than overwriting.
- **User-selected documents (SAF).** Run [CreateDocument](https://developer.android.com/training/data-storage/shared/documents-files) in your UI and pass the writable `content://` URI directly to `saveAs(uri)`. A directory tree URI is not a document; never convert a URI into a filesystem path. The SDK verifies a private copy before writing into the document URI, so allow space for both copies. An existing writable URI may be overwritten, and a provider failure can leave a partial document, so check the result before opening it.

See the [Android file transfer examples](/sdks/android#send-and-receive-files) for saving to private storage and document URIs.

## iOS and macOS

`save()` returns a file URL under `Application Support/Connekt/Inbox`. On iOS this lives inside the app container; on macOS the base depends on the app's sandbox. For a user-visible copy, export or share the verified file through system UI. [Apple file locations](https://developer.apple.com/documentation/technologyoverviews/files-and-directories)

- **Atomic no-clobber publication.** The SDK writes to a private temp file (or managed resume checkpoint), calls `fsync`, verifies SHA-256, and publishes atomically with `renameatx_np(..., RENAME_EXCL)`.
- **Security-scoped directories.** For a folder outside the sandbox, keep [security-scoped access](https://developer.apple.com/documentation/uikit/providing-access-to-directories) active until the awaited save finishes. The SDK needs permission to create a temporary file in that directory and atomically rename it to its final name. An exact `saveAs(url)` target must be unused. If a third-party provider does not support exclusive rename, save privately first and export afterward.
- **Photos.** Photo library access is separate. For an add-only Photos workflow, configure `NSPhotoLibraryAddUsageDescription` and handle authorization in your app. [Apple media authorization](https://developer.apple.com/documentation/avfoundation/requesting-authorization-to-capture-and-save-media) · [Swift file examples](/sdks/ios#send-and-receive-files)

## Browsers

`@connekt/client` provides four save methods so every browser and network environment can receive SHA-256 verified files:

| Method | Backing store | When to use |
| --- | --- | --- |
| `file.save(options?)` | Origin Private File System (OPFS) under `connekt/inbox` | Durable storage and large files in a secure context (HTTPS or `http://localhost`) on browsers with writable OPFS handles. Returns `FileSystemFileHandle`. |
| `file.saveTo(dirHandle, options?)` | User-chosen directory via `showDirectoryPicker()` | Writing verified files with collision naming into a user-selected folder on Chromium desktop browsers. Returns `FileSystemFileHandle`. |
| `file.saveAs(fileHandle, options?)` | User-chosen file via `showSaveFilePicker()` | Writing verified bytes into a single user-selected file handle on Chromium desktop browsers. Returns the same handle. |
| `file.saveAsBlob(options?)` | In-memory `Blob` | **Universal fallback.** Works on **Safari, Firefox, iOS WebKit, WKWebView, Android WebView, and plain HTTP LAN pages (`http://192.168.x.x`)** with zero dependency on `navigator.storage` (OPFS) or the File System Access API. Returns a verified `Blob`. |

`file.saveAsBlob()` verifies the full SHA-256 digest incrementally and sends the exact same verified `FileReceipt` back to the sender as disk-backed saves. Because the received bytes live in memory until released, pass `maxBytes` (for example `50 * 1024 * 1024`) to bound RAM usage—especially on mobile browsers and WebViews—and revoke object URLs created with `URL.createObjectURL(blob)` once no longer needed.

### Choose OPFS or `saveAsBlob()` at runtime

Check browser storage capabilities once and pick `save()` when writable OPFS is available, or fall back to `saveAsBlob()` anywhere else:

```js
const canUseOpfs =
  window.isSecureContext &&
  typeof navigator.storage?.getDirectory === "function" &&
  typeof window.FileSystemFileHandle?.prototype?.createWritable === "function";

async function receiveVerifiedFile(file) {
  if (canUseOpfs) {
    const handle = await file.save({ maxBytes: 200 * 1024 * 1024 });
    return handle.getFile();
  }
  return file.saveAsBlob({ maxBytes: 50 * 1024 * 1024 });
}
```

You can also inspect every storage capability on the current page:

```js
console.table({
  secureContext: window.isSecureContext,
  privateStorage: typeof navigator.storage?.getDirectory === "function",
  writableFiles: typeof window.FileSystemFileHandle?.prototype?.createWritable === "function",
  directoryPicker: typeof window.showDirectoryPicker === "function",
  filePicker: typeof window.showSaveFilePicker === "function",
  filePromises: typeof Promise.withResolvers === "function"
});
```

Key browser behavior notes:

- **Plain HTTP LAN pages.** A page served from `http://192.168.x.x` usually lacks a [secure context](https://developer.mozilla.org/en-US/docs/Web/Security/Defenses/Secure_Contexts), so OPFS (`file.save()`) is unavailable. Use `file.saveAsBlob()` on plain HTTP LAN pages, or serve over HTTPS / `http://localhost` when you need OPFS.
- **Hub address on HTTPS pages.** HTTPS pages may block plain `ws://` connections. For a secure network deployment, terminate TLS on a trusted `wss://` proxy forwarding WebSocket upgrades to the Hub's `/ws` route, and keep the Hub's control endpoints private. [WebSocket security](https://developer.mozilla.org/en-US/docs/Web/API/WebSockets_API/Writing_WebSocket_client_applications)
- **OPFS origin scope.** OPFS belongs to the [page's origin](https://developer.mozilla.org/en-US/docs/Web/Security/Defenses/Same-origin_policy). Changing the page's scheme, host, or port selects a different inbox; changing only the Hub WebSocket URL leaves the page's inbox unchanged.
- **User-visible pickers.** Request a [directory](https://developer.mozilla.org/en-US/docs/Web/API/Window/showDirectoryPicker) or [file](https://developer.mozilla.org/en-US/docs/Web/API/Window/showSaveFilePicker) handle inside a user gesture before calling `saveTo()` or `saveAs()`. A [successful close](https://developer.mozilla.org/en-US/docs/Web/API/FileSystemFileHandle/createWritable) replaces the selected file handle; use one handle per transfer.

See the [Web Client file examples](/sdks/web#send-and-receive-files).

## WebViews

Choose one receiver for each transfer. A native Client and a page running `@connekt/client` inside a WebView appear as two separate peers; target the one that owns the destination so you do not transfer and save two copies.

- **When the page owns the file (images, JSON, moderate assets):** Use **`file.saveAsBlob({ maxBytes })`** inside WKWebView or Android WebView. It requires neither OPFS nor the File System Access API and still verifies SHA-256 before acknowledging receipt. You can render the returned `Blob` immediately with `URL.createObjectURL(blob)`.
- **When the native app owns the file (large files, durable disk storage, SAF, or Photos):** Receive the file with the Android or Swift SDK instead so it benefits from USB + Wi-Fi multipath, disk-backed auto-resume, and native storage. Pass only a short-lived file ID or preview status to a trusted page rather than exposing raw paths, content URIs, or native filesystem APIs to JavaScript.

Platform WebView checklists:

- **Android WebView.** Handle [`onShowFileChooser`](https://developer.android.com/reference/android/webkit/WebChromeClient) if the page uses `<input type="file">`. Validate returned URIs, restrict native messages to trusted origins and frames, and avoid exposing privileged actions through [JavaScript interfaces](https://developer.android.com/privacy-and-security/risks/insecure-webview-native-bridges).
- **WKWebView.** Check the configured [`WKWebsiteDataStore`](https://developer.apple.com/documentation/webkit/wkwebsitedatastore) (a non-persistent store drops OPFS data when closed) and verify the sending [`WKFrameInfo`](https://developer.apple.com/documentation/webkit/wkframeinfo) origin before accepting messages from JavaScript.

Test selection, cancellation, size-limit rejection, and reopening the app on each real target device. Desktop Chrome tests alone do not exercise iOS WebKit or Android WebView behavior.

## Desktop Hubs

Select a writable directory owned by the desktop app. All three desktop Hub SDKs verify the full SHA-256 digest before publishing atomically without clobbering existing files, and all three use unified numbered collision naming (`photo (1).png`) by default:

- **Rust (`connekt-hub`)**: Stages verified bytes in a private temp file (or managed resume checkpoint), syncs to disk, and publishes atomically without replacement via OS primitives (`renameatx_np(..., RENAME_EXCL)` on macOS, `link`/`renameat2` on Linux, and non-replacing `MoveFileExW` on Windows). If source and destination span filesystems (such as moving from a checkpoint onto a mounted volume), it falls back to a staged copy-and-sync in the destination directory followed by atomic no-clobber publication.
- **Node.js (`@connekt/hub`)**: Stages to a private temp file in the destination directory and attempts `link()`. On filesystems without hard links (including exFAT, FAT32, and certain external/network mounts), it automatically falls back to the bundled runtime binary's native no-clobber publisher so transfers succeed without failing on exFAT.
- **Python (`connekt-hub`)**: Uses non-replacing `os.rename()` on Windows, and on macOS/Linux tries `os.link()` first and automatically falls back to `renameatx_np(..., RENAME_EXCL)` (macOS) or `renameat2(..., RENAME_NOREPLACE)` (Linux) when hard links are unsupported (such as exFAT).

In Electron, keep native file operations in the main process (`@connekt/hub`) and expose only explicit, validated actions to renderer processes.

See the [File Transfers guide](/file-transfer) and [Multipath and resume](/file-transfer#multipath-and-resume) for error codes, checkpoints, and recovery steps.
