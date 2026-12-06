# Security Policy

## Supported Versions

Security fixes are applied to the latest minor release on the `main` branch.

| Version | Supported |
| ------- | --------- |
| latest (`0.1.x` / `main`) | Yes |
| older releases | No |

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues or pull requests.

Instead, report vulnerabilities privately via GitHub's Private Vulnerability Reporting flow:

1. Open the repository's **Security** tab at `https://github.com/K0ST/Connekt/security/advisories`.
2. Click **"Report a vulnerability"** and include:
   - Affected component (`connekt-core`, `connekt-hub`, Android SDK, iOS SDK, JS/TS SDK, or Python SDK) and version/commit SHA.
   - Reproduction steps or proof-of-concept.
   - Potential impact and suggested mitigation, if known.

### Response Expectations

- **Initial acknowledgement**: within 3 business days.
- **Triage & fix plan**: within 7 business days for confirmed issues.
- **Coordinated disclosure**: we will work with you on a release timeline and credit you in the advisory unless you prefer to remain anonymous.

## Security Model & Scope Notes

- **Debug / local-dev design**: Connekt is designed for developer workstations, QA labs, and trusted local networks (USB ADB reverse, USB `usbmuxd`, and optional LAN WebSocket).
- **Production release safety**: Mobile applications should bind `connekt-sdk-no-op` (Android) or `ConnektNoOp` (iOS) in release builds so no network sockets, listeners, permissions, or debug channels ship to end users.
- **Control API loopback default & LAN opt-in (`connekt-hub`)**:
  - Even when listening on `0.0.0.0:9527` so mobile devices can reach LAN device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`, `/demo/renderers.js`), **Control routes** (`/`, `/api/v1/*`, `/api/v1/control`) accept **loopback clients only** (`127.0.0.1`, `::1`, `::ffff:127.0.0.1`) by default and reject non-loopback requests with `403 Forbidden`.
  - Remote LAN control requires explicitly passing `--lan-control` (`CONNEKT_LAN_CONTROL`), which enforces Bearer token authentication (using `--auth-token` / `CONNEKT_AUTH_TOKEN`, or an auto-generated 256-bit OS CSPRNG token emitted via startup logs and `--ready-json`, never exposed on `/api/v1/health`). Passing `--auth-token <token>` explicitly enforces Bearer authentication (`Authorization: Bearer <token>`, plus `?token=` fallback on `/api/v1/control` and `/` when `Authorization` is absent) on **all** Control requests including loopback.
  - Sidecar mode (`--listen 127.0.0.1:0 --no-lan-ws`) binds strictly to loopback with zero extra configuration.
- **Strict CORS & Control WebSocket `Origin` enforcement**: All Control routes (`/`, `/api/v1/*`, `/api/v1/control`) enforce strict `Origin` validation. By default (`--lan-control` off), only absent `Origin` (CLI/native/Node/Python/Sidecar clients), exact loopback origins (`http(s)://127.0.0.1(:port)?`, `http(s)://localhost(:port)?`, `http(s)://[::1](:port)?`), and origins explicitly listed via `--allow-origin` (`CONNEKT_ALLOW_ORIGIN`) are allowed. When `--lan-control` is enabled, an `http`/`https` `Origin` whose canonical `(host, effective_port)` exactly matches the request's single `Host` header is also permitted (so the built-in Web Debugger at `http://<lan-ip>:<port>/?token=<token>` works out of the box with mandatory Bearer / `?token=` auth, while third-party cross-origin web apps still require `--allow-origin`). Untrusted, `null` (including `file://`), malformed, multiple-header, mismatched-host/port, and spoofed origins (such as `localhost.evil.com` or `evil.localhost`) are rejected with `403 Forbidden` across HTTP GET/POST/OPTIONS and WebSocket upgrades.
- **USB transport trust precedence (session lifetime + offline grace window)**: Once a reliable session authenticates over physically tethered USB (`adb` or `usbmux`), `connekt-core` marks the session as USB-authenticated for its entire lifetime — while USB is active, after failing over onto Wi-Fi, and while suspended inside its offline grace window (`session_resume_timeout`, default `10s`). Until the session expires (`PeerOffline`), lower-trust network (`lan`, `relay`, custom) `HELLO` handshakes carrying a mismatched `session_id` or legacy non-reliable handshake are rejected cleanly without disturbing the session. Pure Wi-Fi sessions (never USB-authenticated) and reconnects after grace expiry remain in trusted-LAN convenience mode. On mobile clients, a standby LAN link receiving a non-resumed `HELLO_ACK` or mismatched per-instance `hub_id` (`hub-<32 hex>`) cannot displace an active healthy USB link.
- **Client transport & Web Demo hardening**: Android `wss://` connections enforce TLS certificate hostname verification (compatible with Android API 21+), and the embedded Web Debugger / H5 Companion renders peer names/aliases using safe DOM `textContent` and enforces sender-only alias updates.
