//! Exercise the USB transport against a local ADB protocol stub. No adb binary or device is used.
use connekt_core::{
    protocol::write_frame, AdbClient, AdbConfig, AdbTransport, Frame, FrameType, InboundConnection,
    Transport,
};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const LIMIT: Duration = Duration::from_secs(3);

struct Device {
    listener: TcpListener,
    serial: &'static str,
    mapped_port: Option<u16>,
}

struct Bridge {
    tracker: TcpStream,
    inbound: mpsc::Receiver<InboundConnection>,
    shutdown: CancellationToken,
    task: JoinHandle<connekt_core::Result<()>>,
}

#[derive(Debug, PartialEq)]
enum Event {
    Listed,
    Occupied,
    Installed,
    Removed,
}

impl Device {
    async fn start(serial: &'static str) -> (Self, Bridge) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let transport = Box::new(AdbTransport::new(AdbConfig {
            adb_server_addr: listener.local_addr().unwrap().to_string(),
            auto_start_server: false,
            reconnect_interval: Duration::from_millis(100),
            ..Default::default()
        }));
        let (tx, inbound) = mpsc::channel(4);
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(transport.run(tx, shutdown.clone()));

        // Keep this exact tracker open and send only one device notification.
        let (mut tracker, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
        assert_eq!(read_command(&mut tracker).await, "host:track-devices-l");
        let device = format!("{serial}\tdevice transport_id:1\n");
        let snapshot = format!("OKAY{:04x}{device}", device.len());
        tracker.write_all(snapshot.as_bytes()).await.unwrap();
        (
            Self {
                listener,
                serial,
                mapped_port: None,
            },
            Bridge {
                tracker,
                inbound,
                shutdown,
                task,
            },
        )
    }

    async fn next_command(&self) -> (TcpStream, String) {
        let (mut socket, _) = self.listener.accept().await.unwrap();
        assert_eq!(
            read_command(&mut socket).await,
            format!("host:transport:{}", self.serial),
            "the transport must keep the original tracker alive"
        );
        socket.write_all(b"OKAY").await.unwrap();
        let command = read_command(&mut socket).await;
        (socket, command)
    }

    async fn respond(&mut self) -> Event {
        let (mut socket, command) = self.next_command().await;
        if command == "reverse:list-forward" {
            let body = self
                .mapped_port
                .map(|p| format!("UsbFfs tcp:19527 tcp:{p}\n"))
                .unwrap_or_default();
            socket
                .write_all(format!("OKAY{:04x}{body}", body.len()).as_bytes())
                .await
                .unwrap();
            return Event::Listed;
        }
        if command == "reverse:killforward:tcp:19527" {
            self.mapped_port = None;
            socket.write_all(b"OKAYOKAY").await.unwrap();
            return Event::Removed;
        }
        let (spec, local) = command
            .split_once(";tcp:")
            .expect("expected reverse:forward");
        if spec == "reverse:forward:norebind:tcp:19527" && self.mapped_port.is_some() {
            socket.write_all(b"OKAYFAIL0004busy").await.unwrap();
            return Event::Occupied;
        }
        assert!(matches!(
            spec,
            "reverse:forward:norebind:tcp:19527" | "reverse:forward:tcp:19527"
        ));
        assert!(
            self.mapped_port.is_none(),
            "replaced another Hub's live mapping"
        );
        self.mapped_port = Some(local.parse().unwrap());
        socket.write_all(b"OKAYOKAY000519527").await.unwrap();
        Event::Installed
    }

    async fn wait_for(&mut self, expected: Event) {
        timeout(LIMIT, async {
            loop {
                let event = self.respond().await;
                assert_ne!(event, Event::Removed, "unexpected deletion during recovery");
                if event == expected {
                    break;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {expected:?} event without a new device notification"));
    }

    async fn connect(&self, bridge: &mut Bridge) -> (TcpStream, InboundConnection) {
        let socket = TcpStream::connect(("127.0.0.1", self.mapped_port.unwrap()))
            .await
            .unwrap();
        let conn = timeout(LIMIT, bridge.inbound.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conn.meta.serial.as_deref(), Some(self.serial));
        (socket, conn)
    }

    async fn stop(&mut self, mut bridge: Bridge) {
        bridge.shutdown.cancel();
        timeout(LIMIT, async {
            loop {
                tokio::select! {
                    result = &mut bridge.task => break result.unwrap().unwrap(),
                    _ = self.respond() => {}
                }
            }
        })
        .await
        .expect("transport did not shut down");
    }
}

async fn read_command(socket: &mut TcpStream) -> String {
    AdbClient::read_length_prefixed(socket)
        .await
        .unwrap()
        .unwrap()
}

async fn assert_connected(socket: &mut TcpStream, conn: &mut InboundConnection) {
    assert!(!conn.disconnect.is_cancelled());
    write_frame(socket, &Frame::new(FrameType::Ping))
        .await
        .unwrap();
    let frame = timeout(LIMIT, conn.reader.read_frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(frame.frame_type, FrameType::Ping);
}

#[tokio::test]
async fn retries_after_live_owner_releases_port_without_usb_replug() {
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (mut device, mut bridge) = Device::start("SER-RETRY").await;
    device.mapped_port = Some(other.local_addr().unwrap().port());
    device.wait_for(Event::Occupied).await;
    device.wait_for(Event::Listed).await;
    // The other Hub releases its mapping but keeps listening locally.
    device.mapped_port = None;
    device.wait_for(Event::Installed).await;
    device.connect(&mut bridge).await;
    device.stop(bridge).await;
    assert_eq!(device.mapped_port, None);
}

#[tokio::test]
async fn restores_deleted_mapping_without_usb_replug() {
    let (mut device, mut bridge) = Device::start("SER-RESTORE").await;
    device.wait_for(Event::Installed).await;
    let (mut socket, mut conn) = device.connect(&mut bridge).await;
    let original = device.mapped_port;
    device.mapped_port = None;
    device.wait_for(Event::Installed).await;
    assert_eq!(device.mapped_port, original);
    assert_connected(&mut socket, &mut conn).await;
    device.connect(&mut bridge).await;
    device.stop(bridge).await;
    assert_eq!(device.mapped_port, None);
}

#[tokio::test]
async fn stalled_mapping_check_keeps_the_listener_and_existing_connections() {
    let (mut device, mut bridge) = Device::start("SER-STALL").await;
    device.wait_for(Event::Installed).await;
    let (mut socket, mut conn) = device.connect(&mut bridge).await;
    let original = device.mapped_port;

    // Leave this socket open without sending a status. The next check must
    // proceed on its own and see that the original mapping is still healthy.
    let (_stalled, command) = timeout(LIMIT, device.next_command()).await.unwrap();
    assert_eq!(command, "reverse:list-forward");
    assert_eq!(
        timeout(LIMIT, device.respond()).await.unwrap(),
        Event::Listed
    );
    assert_eq!(device.mapped_port, original);
    assert_connected(&mut socket, &mut conn).await;
    device.connect(&mut bridge).await;
    device.stop(bridge).await;
    assert_eq!(device.mapped_port, None);
}

#[tokio::test]
async fn preserves_another_live_mapping_during_recovery_and_shutdown() {
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other_port = other.local_addr().unwrap().port();
    let (mut device, bridge) = Device::start("SER-OWNER").await;
    device.wait_for(Event::Installed).await;
    device.mapped_port = Some(other_port);
    device.wait_for(Event::Listed).await;
    device.wait_for(Event::Listed).await;
    device.stop(bridge).await;
    assert_eq!(device.mapped_port, Some(other_port));
}

#[tokio::test]
async fn periodic_checks_preserve_a_split_tracker_message() {
    let (mut device, mut bridge) = Device::start("SER-SPLIT").await;
    device.wait_for(Event::Installed).await;
    let (_socket, conn) = device.connect(&mut bridge).await;
    // Split the empty device list's four-byte length across a health check.
    bridge.tracker.write_all(b"00").await.unwrap();
    device.wait_for(Event::Listed).await;
    assert!(
        !conn.disconnect.is_cancelled(),
        "an incomplete update must not disconnect the device"
    );
    bridge.tracker.write_all(b"00").await.unwrap();
    timeout(LIMIT, conn.disconnect.cancelled())
        .await
        .expect("lost the unplug notification");
    device.stop(bridge).await;
}
