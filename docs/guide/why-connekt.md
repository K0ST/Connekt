# Why Connekt

A desktop tool can collect phone logs, request a screenshot or send a file to a browser. Add a [Hub SDK](/guide/getting-started#hub-sdk) to the tool and a [Client SDK](/guide/getting-started#client-sdk) to each app or page that connects to it.

<ThemeDiagram name="hero" alt="A computer connects to Android, iOS and browser apps through one Hub." />

## What you can build

- **A debug panel.** Stream logs from a phone and change a setting from your desktop.
- **A test runner.** Ask two builds of an app for the same data and compare their replies, even on one phone.
- **A file transfer tool.** Send screenshots or recordings from a test device to your computer.
- **A shared display.** Broadcast a live preview to several screens or use phones as game controllers.

## How to choose an operation

| If you want to… | Use |
| --- | --- |
| Notify an app that a setting changed | A **message** to one app or a group |
| Ask one app for its current state | A **request** that waits for a reply |
| Transfer a file or keep sending video | A **stream** |

Android and iOS connect over USB by default. You can also [enable Wi-Fi](/guide/architecture#what-happens-when-you-unplug) for cable-free use. If you only need Connekt during development, [disable it in release builds](/guide/no-op) while keeping the same calls in your app.

[Add Connekt to your project](/guide/getting-started) · [Watch the demos](/guide/demos#showcase-videos)
