use connekt_hub::ConnektHub;

// Close before yielding to the discovery tasks so the test never probes real devices.
#[tokio::test(flavor = "current_thread")]
async fn create_enables_usb_only_and_close_is_idempotent() {
    let hub = ConnektHub::create().await.unwrap();
    assert!(!hub.is_shutdown());
    assert_eq!(hub.transport_names(), ["adb", "usbmux"]);
    assert_eq!(hub.app_id(), "");
    assert_eq!(hub.channel("chat").name(), "chat");
    hub.clone().close().await;
    assert!(hub.is_shutdown());
    hub.close().await;
    assert!(hub.list_peers().await.is_empty());
}
