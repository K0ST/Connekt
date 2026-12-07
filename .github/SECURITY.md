# Security

Use Connekt for development and testing on trusted devices and networks.
The Hub accepts local control requests by default. Node.js and Python keep browser connections on this computer unless Wi-Fi is enabled. The standalone Demo accepts Client connections from the LAN by default.
App IDs separate groups but anyone who knows an ID can use it. Keep the Hub off the public internet.
See the [control settings](../docs/control-api.md) for network access options.

For production apps, use [the no-op SDKs](../docs/guide/no-op.md) to keep debugging connections out of release builds.

## Report a vulnerability

If you can reproduce a security issue on `main`, [open an issue](https://github.com/K0ST/Connekt/issues/new) asking for a private contact method.
Mention only the affected component. Keep reproduction steps, logs, credentials and other sensitive details out of public issues and pull requests.
Share the version, impact and steps to reproduce once a maintainer provides a private channel.
