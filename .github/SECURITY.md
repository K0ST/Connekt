# Security

Use Connekt for development and testing on trusted devices and networks.
The Hub accepts local control requests by default. In v0.3.0, Node.js and Python keep browser connections on this computer unless Wi-Fi is enabled. The released standalone Demo accepts Client connections from the LAN by default.
Development builds automatically pair mobile apps over a verified USB connection and use encrypted, authenticated connections for their return over Wi-Fi. The first pairing assumes the apps and the local USB service are trusted. An app ID is public and only groups apps; an unpaired wireless client needs a credential to join a paired Hub. Keep the Hub and its pairing records private. [Pairing and revocation](../docs/guide/architecture.md#usb-pairing)
See the [control settings](../docs/control-api.md) for network access options.

For production apps, use [the no-op SDKs](../docs/guide/no-op.md) to keep debugging connections out of release builds.

## Report a vulnerability

If you can reproduce a security issue on `main`, [open an issue](https://github.com/K0ST/Connekt/issues/new) asking for a private contact method.
Mention only the affected component. Keep reproduction steps, logs, credentials and other sensitive details out of public issues and pull requests.
Share the version, impact and steps to reproduce once a maintainer provides a private channel.
