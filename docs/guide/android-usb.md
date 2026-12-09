# Connect an Android phone without USB debugging

Android Open Accessory (AOA) lets your desktop Hub communicate with an Android app over a standard USB data cable even when **USB debugging is turned off**.

Install your Android app with the full Client SDK (`dev.mobra:connekt-client`), plug the phone into the computer with a data cable, and select the phone in your desktop app. Android prompts the user to choose your app for the USB accessory and allow access. Once connected, messages, requests, streams, verified file transfers, and USB-to-Wi-Fi pairing work through the exact same APIs as ADB.

## Choose a phone on the computer

The default Android USB mode is `auto`. An already authorized, wired ADB device connects automatically without switching USB modes. To connect a phone through AOA, list the attached candidates and pass the ID the user selected. Listing devices is read-only and leaves every phone's current USB mode untouched. Selecting a phone for AOA may interrupt an active MTP file copy while Android switches into accessory mode.

::: code-group

```js [Node.js]
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create({ transports: ["usb"] });
const devices = await hub.listAndroidUsbDevices();
// Display device.name and device.port in your device picker.
async function onDeviceSelected(id) {
  const method = await hub.connectAndroidUsb(id); // "aoa" or an existing wired "adb"
  console.log(method);
}
```

```python [Python]
from connekt_hub import AndroidUsbConfig, ConnektHub

hub = ConnektHub.create(
    transports=["usb"],
    android_usb=AndroidUsbConfig(mode="auto"),
)
devices = hub.list_android_usb_devices()
# Display device["name"] and device["port"] in your device picker.
def on_device_selected(device_id):
    method = hub.connect_android_usb(device_id)  # "aoa" or "adb"
    print(method)
```

```rust [Rust]
use connekt_hub::{AndroidUsbConfig, AndroidUsbMode, ConnektHub, TransportPath};

let hub = ConnektHub::configure()
    .with_transports([TransportPath::Usb])
    .with_android_usb(AndroidUsbConfig {
        mode: AndroidUsbMode::Auto,
        ..Default::default()
    })
    .start()
    .await?;

let devices = hub.android_usb_devices().await?;
// Pass the user-selected device.id:
let method = hub.connect_android_usb(&devices[0].id).await?;
```

:::

Use `hub.onClientConnected(...)` or `hub.waitForClient(...)` (`wait_for_client(...)` in Python) to handle the connected Android app. A USB device ID identifies a physical attachment; refresh the list after unplugging, switching modes, or restarting the Hub. While the cable stays attached, the same Hub can reopen the selected accessory if the Android app restarts. If a second Hub tries to open an accessory already in use by another Hub, it receives `USB_BUSY`.

| Desktop SDK | Require AOA mode | List and select |
| --- | --- | --- |
| Node.js | `androidUsb: { mode: "aoa" }` in `ConnektHub.create` | `listAndroidUsbDevices()`, `connectAndroidUsb(id)` |
| Python | `android_usb=AndroidUsbConfig(mode="aoa")` in `ConnektHub.create` | `list_android_usb_devices()`, `connect_android_usb(id)` |
| Rust | `.with_android_usb(AndroidUsbConfig { mode: AndroidUsbMode::Aoa, ..Default::default() })` | `android_usb_devices().await`, `connect_android_usb(&id).await` |

- `auto` (default) prefers an authorized wired ADB connection to the selected phone and falls back to AOA.
- `aoa` opens only the AOA accessory interface for Android.
- `adb` uses Android's existing ADB debugging connection and disables the AOA picker.

The separate `transports` option controls cable or LAN access for the whole session. For example, `transports: ["usb"]` with `androidUsb: { mode: "aoa" }` allows Android AOA and iPhone USB (`usbmux`) on the same Hub. In Rust, `ConnektHub::configure()` includes `usbmux` by default when USB is allowed; if you assemble transports manually with `ConnektHub::builder()`, add `.with_usbmux(UsbmuxConfig::default())` to enable iPhone USB.

## Android app setup

Out of the box, the full Android SDK matches the default accessory identity: manufacturer `Connekt` and model `Connekt Hub`. Android supplies the system permission dialog and can launch your app when the accessory attaches.

The SDK checks existing grants before opening the accessory. For an app that is already open, a Connect button can call `Connekt.transports.requestUsbAccessoryPermission()` (or `client.transports.requestUsbAccessoryPermission()`). It returns `true` when a matching accessory is attached and permission already exists or has been requested. To receive the grant or denial result in your own component, pass an explicit app-owned `PendingIntent`, then check `UsbManager.hasPermission(accessory)` when it fires and observe the normal Client connection state for handshake completion. The [no-op SDK](./no-op.md) omits the accessory component and always returns `false`.

### Customize the accessory identity

To display your own product name in Android's USB chooser, configure the exact same `manufacturer` and `model` in **all three places** (the Hub can customize `description` independently):

::: code-group

```js [Node.js]
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create({
  androidUsb: {
    accessory: {
      manufacturer: "Example",
      model: "Camera Desk",
      description: "Studio Mac",
    },
  },
});
```

```python [Python]
from connekt_hub import AndroidUsbConfig, ConnektHub, UsbAccessoryIdentity

hub = ConnektHub.create(
    android_usb=AndroidUsbConfig(
        accessory=UsbAccessoryIdentity(
            manufacturer="Example",
            model="Camera Desk",
            description="Studio Mac",
        )
    )
)
```

```rust [Rust]
use connekt_hub::{AndroidUsbConfig, AndroidUsbMode, ConnektHub, UsbAccessoryIdentity};

let hub = ConnektHub::configure()
    .with_android_usb(AndroidUsbConfig {
        mode: AndroidUsbMode::Auto,
        accessory: UsbAccessoryIdentity {
            manufacturer: "Example".into(),
            model: "Camera Desk".into(),
            description: "Studio Mac".into(),
        },
    })
    .start()
    .await?;
```

```kotlin [Android (Kotlin)]
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.UsbAccessoryIdentity

Connekt.init(context) {
    usb {
        accessory = UsbAccessoryIdentity(
            manufacturer = "Example",
            model = "Camera Desk",
        )
    }
}
```

:::

Then override `res/xml/connekt_usb_accessory.xml` in your Android app module so Android matches your accessory filter before your app starts:

```xml
<?xml version="1.0" encoding="utf-8"?>
<resources>
    <usb-accessory manufacturer="Example" model="Camera Desk" />
</resources>
```

The Hub sends these strings when switching the phone into accessory mode. Reconnect the cable and select the phone again to apply updated labels to an existing attachment. Android controls the chooser wording and remembers grants according to OS settings. Only one Android app can open a given accessory at a time, so separate products should use distinct `manufacturer`/`model` pairs.

## Host access and troubleshooting

- **macOS**: The Hub accesses USB interfaces directly via IOKit with no extra driver.
- **Linux**: The user needs permission on the USB device both before and after Android switches into accessory mode (`18d1:2d00` / `18d1:2d01`). Add appropriate udev rules in managed setups.
- **Windows**: Requires WinUSB on the USB interface the Hub opens. A phone exposing only the Windows MTP driver may need WinUSB driver setup before the first accessory switch. See [nusb platform support](https://docs.rs/nusb/0.2.9/nusb/#platform-support).
- **Phone not listed or handshake times out**: Verify you are using a data cable (not charge-only), unlock the phone, and refresh the device list. If the Hub times out waiting for the Android app, open the app, confirm the accessory permission dialog and `res/xml/connekt_usb_accessory.xml` filter match, and retry. See the [Android USB accessory guide](https://developer.android.com/develop/connectivity/usb/accessory).
