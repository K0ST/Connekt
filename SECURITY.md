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
- **Production release safety**: Mobile applications should bind `connekt-sdk-no-op` (Android) or `ConnektNoOp` (iOS) in release builds so no network sockets, listeners, or debug channels ship to end users.
- **LAN exposure**: When running `connekt-hub` in Sidecar mode (`--listen 127.0.0.1:0 --no-lan-ws`), the Control API and WebSocket endpoints bind strictly to loopback. Only expose `--listen 0.0.0.0:<port>` on trusted local networks.
