# Architecture & Failover

Your desktop app creates a **Hub**. Each connected app or browser tab runs a **Client** and has its own address (`peer_id`). You can reach one app even when several share a phone. The Hub also forwards messages, requests, streams, and file transfers between Clients.

<ThemeDiagram name="architecture" alt="A desktop app hosts the Hub. Android, iOS and browser Clients connect over USB or the local network." />

## How the SDKs work together

- **Hub SDK** — [Node.js and Electron](/sdks/typescript) and [Python](/sdks/python) bundle a local Hub runtime with the SDK (see [Start and stop a Hub](/sdks/python#start-and-stop-a-hub)). The [Rust SDK](/sdks/rust) runs the Hub directly in-process. Starting a Hub needs no separate download.
- **Client SDK** — [Android](/sdks/android) and [iOS](/sdks/ios) connect over USB by default and reconnect over encrypted Wi-Fi once paired. [Web pages](/sdks/web) and [Swift apps on macOS](/sdks/ios#macos) connect over WebSocket. The Hub and Client can also run on the same computer.

For example, an Electron main process creates the Hub with `@connekt/hub`. A window running `@connekt/client` joins it with the address from `hub.url`. Closing the window disconnects that Client, while the Hub keeps serving other windows and phones until the main process closes it.

## Inspect paths and connection health

A **peer** is the app you address. Its **session** holds the requests, streams, and acknowledgements for that conversation. Each **path** is one physical transport connection carrying traffic on the next hop. A phone connected over USB and Wi-Fi has one peer entry and two active paths. When Client A sends to Client B through the Hub, each side of the Hub manages its own set of paths independently.

On the Hub, read `hub.get_peer(peer_id).await` in Rust, `client.connection` in Node.js or Python, or request `GET /api/v1/peers` on the local control API. Look at `connection.status`, `connection.active`, and `connection.paths` on the peer. On a Client, `client.connection` describes its local connection to the Hub. The Hub only reports paths that have established a session; a radio that is switched on but unconnected is outside that list.

| What to inspect | How to read it |
| --- | --- |
| Each path | `transport` identifies the driver (`adb`, `aoa`, `usbmux`, `lan`, or a custom name). `group` identifies the physical resource group (`usb`, `lan`, `relay`, or `custom:<group>`). Unverified wireless ADB is grouped under `lan` because it shares the Wi-Fi radio. |
| Path quality | With multipath negotiated, the Hub and mobile Clients report per-path `rtt_ms`, `jitter_ms`, observed `tx_bytes_per_sec` / `rx_bytes_per_sec`, and `queued_bytes`. Read send and receive rates from the observer's point of view. A zero value can mean no traffic has been measured yet. |
| Preferred path | `active` identifies the default transport for ordinary messages and requests. A multipath file transfer can use several allowed physical groups at once. The path list and connection events describe the session, while [file progress and segments](/file-transfer#progress-and-segments) describe an individual transfer. |

## Multipath and failover

When a mobile Client connects over both USB and Wi-Fi to the same Hub, Connekt negotiates domain-scoped multipath (`multipath_v1`) on a single reliable session:

- **Independent lanes prevent head-of-line blocking.** Ordinary messages and requests share Lane 0, while each binary stream has its own sequence domain. A heavy file transfer or media stream does not stall small RPC requests.
- **RTT-aware scheduling with anti-ping-pong hysteresis.** Each active path tracks smoothed RTT, jitter, observed directional throughput, and queue depth. Under an explicit `transports` preference, Lane 0 picks the highest-ranked healthy transport; among equal-rank paths, it favors lower latency and queue depth. Active sequential streams stay pinned unless another path maintains a sustained advantage or the current path stalls or drops.
- **Parallel USB + Wi-Fi file aggregation & dynamic USB join.** For verified file transfers of 2 MiB and larger, the sender splits the file into blocks (256 KiB or 1 MiB) and schedules them in parallel across distinct physical groups (`usb` and `lan`) using work-stealing, tail-end takeover, and adaptive gain protection. If a large transfer begins over Wi-Fi and you plug in a USB cable mid-transfer, the new USB link joins dynamically and accelerates the in-flight transfer without restarting.
- **Automatic resume checkpoints.** For transfers of 256 KiB and larger, receivers persist validated partial files and completed-range checkpoints (keyed by peer, channel, name, fast sampling fingerprint, and size, retained up to 24 hours). If all links drop past the session resume window or either app restarts, the next transfer attempt picks up from the saved ranges and verifies the full-file SHA-256 before atomic publication. See [Multipath and resume](/file-transfer#multipath-and-resume).

### What happens when you unplug

When both USB and Wi-Fi are connected to the same Hub, unplugging the cable shifts traffic to Wi-Fi automatically without dropping the peer's session or address.

<ThemeDiagram name="failover" alt="An app switches to Wi-Fi when the cable is unplugged and returns to USB when reconnected." />

| Connection before unplugging | What to expect |
| --- | --- |
| USB only | Communication pauses. Plug back in within 10 seconds to resume the session in-memory with default settings; verified file transfers can also resume from disk checkpoints after a longer outage. |
| USB and Wi-Fi | Unacknowledged frames replay seamlessly over Wi-Fi and the app keeps its peer ID. When USB reconnects, USB rejoins active multipath file transfers and becomes the preferred path again. |

The Hub lists the app once, even with both connections active. The Node.js and Python SDKs expose connected apps in `hub.clients`. In low-level peer lists, an empty `transports` array indicates the peer is currently unreachable while within its recovery window.

### Custom transports and physical groups

Android (`StreamTransportClient.physicalGroup`) and Swift (`attachTransport(_:name:physicalGroup:)`) let applications supply custom reliable transports alongside built-in drivers.

- Give a custom transport a `physicalGroup` label (1–64 ASCII characters matching `[A-Za-z0-9._-]`). The Hub namespaces custom groups as `custom:<group>` so they can never collide with built-in groups (`usb`, `lan`, `relay`).
- Assign the **same** `physicalGroup` to drivers that share one physical radio or bottleneck so the multipath file scheduler does not double-schedule over the same link. Assign **distinct** labels to independent hardware links so they aggregate in parallel.
- On Swift, `attachTransport` requires a started, unpaired session configured with `pairing = PairingConfig(mode: .optional)` and `transports = nil`.

## USB pairing

Start the desktop and mobile apps normally and connect a USB cable. As soon as the apps communicate over a verified USB connection (ADB, AOA, or Apple usbmux), they exchange and save a private pairing record in the background. Once both apps have local network access, the phone reconnects over encrypted pinned-TLS Wi-Fi, even if both apps restart or the computer changes IP address or port. A phone hotspot also works when both devices can reach each other.

The phone remembers the Hub certificate it received during pairing. When a Hub advertises a new address on the LAN, the phone verifies that certificate before presenting its own ECDSA P-256 identity proof. Another computer with the same product name or `appId` cannot impersonate the paired Hub.

### Wireless pairing (codes, QR, and approval)

When a USB cable is unavailable, mobile Clients and Hubs can pair wirelessly over the Hub's `/pair` TLS endpoint using three built-in methods:

1. **QR payload (`connekt://pair?...`)** — The Hub calls `createPairingCode()` and displays `qrPayload`, which embeds the pinned TLS certificate fingerprint and a 128-bit one-time secret. The mobile app passes the scanned URI to `pairWithCode(qrPayload)`.
2. **6-digit pairing code (CPace-X25519 PAKE)** — The Hub displays the short 6-digit `code` from `createPairingCode()`. The mobile app calls `pairWithCode(code)`, running a CPace-X25519 password-authenticated key exchange bound to the Hub's TLS certificate so an on-path eavesdropper cannot brute-force the short code.
3. **LAN discovery + 6-digit SAS approval** — The mobile app discovers nearby Hubs with `discoverHubs()`, calls `requestPairing(hub, onVerificationCode)`, and displays a 6-digit Short Authentication String (SAS) derived via commit-before-reveal. The Hub receives the request in `onPairingRequest(...)` and approves or rejects it after the user confirms the matching code.

Control allowed bootstrap methods with `pairing.methods` (default `["usb", "code", "approval"]` when USB is enabled, or `["code", "approval"]` for LAN-only Hubs). Network permission is separate from pairing: if the user declines Local Network access on iOS or Android, USB keeps working.

Manage saved pairings on either side:

- **Node.js**: `await hub.listPairedClients()` and `await hub.forgetClient(id)`
- **Python**: `hub.list_paired_clients()` and `hub.forget_client(id)`
- **Rust**: `hub.paired_peers()` and `hub.forget_peer(peer_id)`
- **Android & Swift**: `client.transports.pairedHubIds()` and `client.transports.forgetHub(id)`

Forgetting a paired peer immediately closes its encrypted LAN connection and invalidates its credential on that side.

The Hub stores pairing records across launches in a deterministic directory derived from `appId` (or `"default"` when omitted). Pass `pairing: { dir }` (Node.js), `pairing=PairingConfig(dir=...)` (Python), or `PairingConfig { dir: Some(...), ..Default::default() }` (Rust) when an app needs a dedicated storage directory (such as separate desktop profiles). If a mobile app loses its local key while keeping the same client ID, forget that client on the Hub and pair again.

A browser on the same computer can connect to `hub.url` on loopback even in the default `pairing.mode = "required"`. To also accept unpaired LAN Clients (such as browsers or `optional`-mode mobile clients on a trusted local network), set `pairing.mode = "optional"` (`PairingMode::Optional` in Rust) and share an address from the Hub's LAN URL list. Paired phones continue using their encrypted pinned-TLS connection, and Hub control endpoints stay bound to loopback.

## Connection policy

Omitting `transports` allows both USB and LAN with USB preferred and automatic multipath / hot-standby failover. Node.js and Python also accept local Web Clients on this computer.

Set `transports` to an ordered unique list of `"usb"` and `"lan"` when an app needs a limit or a preference. The allowed set applies to messages, requests, streams, and files, including retries. For ordinary messages and requests over multipath, an explicit order selects the highest-ranked healthy transport, while paths of equal rank use latency and queue depth. Multipath file transfers aggregate across allowed distinct physical groups.

| What you want | Set `transports` on the Hub | If the preferred connection drops |
| --- | --- | --- |
| Require a cable | `["usb"]` | Wait for a verified cable within the recovery window. Even a local browser cannot join. |
| Local network only | `["lan"]` | Use another allowed WebSocket if available. |
| Prefer LAN with USB backup | `["lan", "usb"]` | Switch to USB, then return to the network when it recovers. |

Paired phones can reconnect wirelessly by default (`pairing.mode = "required"`). Putting `"lan"` first prefers LAN for ordinary messages and requests when both paths are ready. To accept unpaired LAN Clients (such as a browser on another device), set `pairing.mode = "optional"` separately. A Web Client uses one transport adapter at a time (WebSocket by default).

- Both ends must allow a connection. If they have no transport in common, the Hub times out; when a handshake can be exchanged, the mobile Client reports the rejection reason.
- The Hub's first allowed preference wins, then the Client's; USB wins by default, and equal choices keep the current connection. Keep `transports` nonempty and list each value (`"usb"` or `"lan"`) at most once. Do not configure `pairing` or `lan.url` when `"lan"` is omitted, and do not configure `androidUsb` / `usb` when `"usb"` is omitted.
- When either end sets an explicit policy, USB requires a verified wired ADB or Apple usbmux connection, or the selected Android accessory (AOA) interface. Wireless ADB, a remote bridge, or missing cable metadata does not qualify as wired USB.
- For Client-to-Client forwarding, both sessions must allow compatible connection families. Direct sends from the Hub use each recipient's own session policy.

Read `client.connection` again after a switch. `active` shows `adb`, `aoa`, `usbmux`, or `lan` (see [Android USB accessory setup](./android-usb.md) for `aoa`). `standby` lists ready backups, including multiple WebSocket links when present, and `blocked` lists excluded choices. During recovery, `active` is empty and `reason` explains the last change, such as `all_links_lost`.

[Node.js](/sdks/typescript) · [Python](/sdks/python) · [Rust](/sdks/rust) · [Android](/sdks/android) · [Swift](/sdks/ios)

## If the connection drops

A phone can reconnect after a request has already timed out. The default request timeout is **5 seconds**, while the Hub waits **10 seconds** for the phone to reconnect and resume its session in memory. Check the result before repeating an action.

If the Hub restarts or the 10-second session resume window expires, raw streams must be opened again. A browser tab reconnects automatically by default, but open raw streams end and pending requests fail when its WebSocket drops.

[Verified file transfers](/file-transfer) handle each recipient independently and persist resume checkpoints on disk across longer outages and restarts. If a connection drops right after the receiver commits a file, the sender can miss the receipt and report `unconfirmed`; check that recipient before retrying.

[Check what a successful send means](/api#what-success-failure-mean) · [Try the device demos](/guide/demos#build-run)
