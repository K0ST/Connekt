use connekt_hub::{ConnektHub, PairingConfig, PairingMode, TransportPath};

#[tokio::test(flavor = "current_thread")]
async fn customizing_one_setting_keeps_default_transports() {
    let dir = tempfile::tempdir().unwrap();
    let hub = ConnektHub::configure()
        .with_app_id("editor")
        .with_pairing(PairingConfig {
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .with_usbmux(Default::default())
        .start()
        .await
        .unwrap();
    let mut names = hub.transport_names().to_vec();
    names.sort();
    assert_eq!(names, ["adb", "aoa", "usbmux"]);
    assert!(hub.paired_lan_enabled());
    assert_eq!(hub.pairing_mode(), PairingMode::Required);
    assert!(hub.lan_ws_urls().await.is_empty());
    hub.close().await;

    let hub = ConnektHub::configure()
        .with_app_id("editor")
        .with_pairing(PairingConfig {
            mode: PairingMode::Optional,
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap();
    assert!(hub.transport_names().iter().any(|name| name == "lan_ws"));
    assert!(hub.paired_lan_enabled());
    assert_eq!(hub.pairing_mode(), PairingMode::Optional);
    assert!(!hub.requires_paired_lan());
    hub.close().await;

    let usb_only = ConnektHub::configure()
        .with_app_id("editor")
        .with_transports([TransportPath::Usb])
        .start()
        .await
        .unwrap();
    assert!(!usb_only.paired_lan_enabled());
    assert!(!usb_only.transport_names().iter().any(|name| name == "lan_ws"));
    usb_only.close().await;
}

// Close before yielding to the discovery tasks so the test never probes real devices.
#[tokio::test(flavor = "current_thread")]
async fn create_enables_usb_only_and_close_is_idempotent() {
    let hub = ConnektHub::create().await.unwrap();
    assert!(!hub.is_shutdown());
    assert_eq!(hub.transport_names(), ["adb", "usbmux", "aoa"]);
    assert_eq!(hub.app_id(), "");
    assert_eq!(hub.channel("chat").name(), "chat");
    hub.clone().close().await;
    assert!(hub.is_shutdown());
    hub.close().await;
    assert!(hub.list_peers().await.is_empty());
}
