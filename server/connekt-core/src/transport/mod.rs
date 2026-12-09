pub mod adb;
pub mod aoa;
pub use aoa::{AndroidUsbConfig, AndroidUsbDevice, AndroidUsbMode, UsbAccessoryIdentity};
pub mod bonjour;
pub mod net;
pub mod tcp;
pub mod usbmux;
pub mod ws;

use crate::error::Result;
use crate::protocol::{Frame, TransportKind};
use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use adb::{AdbClient, AdbConfig, AdbDevice, AdbTransport};
pub use bonjour::{
    spawn_bonjour_advertiser, spawn_bonjour_advertiser_task, spawn_bonjour_for_app, BonjourConfig,
    CONNEKT_BONJOUR_SERVICE_TYPE,
};
pub use net::{
    bound_lan_ws_urls, discover_lan_interfaces, is_routable_lan_ipv4, local_lan_broadcast_addrs,
    local_lan_ws_urls, LanInterface,
};
pub use tcp::{
    into_stream_frame_connection, into_tcp_frame_connection, StreamFrameReader, StreamFrameWriter,
    TcpFrameReader, TcpFrameWriter,
};
pub use usbmux::{
    UsbmuxConfig, UsbmuxTransport, DEFAULT_USBMUX_PORT_END, DEFAULT_USBMUX_PORT_START,
};
pub use ws::{
    default_hub_name, into_ws_frame_connection, spawn_udp_discovery_broadcaster,
    spawn_udp_discovery_for_app, spawn_udp_discovery_for_listener, DiscoveryBeacon, DiscoveryProbe,
    LanWsConfig, LanWsTransport, WsFrameReader, WsFrameWriter, DEFAULT_LAN_DISCOVERY_PORT,
    DEFAULT_LAN_WS_PATH,
};

/// Stable cross-platform USB defaults. A port collision never grants access:
/// the handshake checks the full, case-sensitive product id on every link.
pub fn app_usb_base_port(app_id: &str) -> Option<u16> {
    let id = app_id.trim();
    if id.is_empty() {
        return None;
    }
    let hash = id.bytes().fold(0x811c9dc5u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x01000193)
    });
    Some(20_000 + (hash % 4_000) as u16 * 11)
}

/// Metadata attached by a `Transport` to every newly accepted connection.
#[derive(Debug, Clone)]
pub struct ConnectionMeta {
    /// A locally verified adbd reverse to the dedicated, daemon-owned Android socket.
    /// Always false on the legacy TCP reverse and on non-ADB links.
    pub adb_pairing: bool,
    /// Set only when the local transport verified a physical USB connection.
    /// Never infer this from the peer-provided HELLO or serial alone.
    pub wired_usb: bool,
    pub transport: TransportKind,
    /// Device identifier supplied by the host transport, including wireless ADB.
    pub serial: Option<String>,
    /// Optional human-readable remote endpoint address for diagnostics.
    pub remote_addr: Option<String>,
}

/// Async reader half of a transport-agnostic frame connection.
#[async_trait]
pub trait FrameReader: Send + 'static {
    /// Reads the next complete frame. Returns `Ok(None)` on clean EOF.
    async fn read_frame(&mut self) -> Result<Option<Frame>>;
}

/// Async writer half of a transport-agnostic frame connection.
#[async_trait]
pub trait FrameWriter: Send + 'static {
    /// Writes a complete frame and flushes the underlying channel.
    async fn write_frame(&mut self, frame: &Frame) -> Result<()>;

    /// Gracefully shuts down the writer half.
    async fn close(&mut self) -> Result<()>;
}

/// A newly accepted full-duplex connection handed off from a `Transport` to `ConnektHub`.
pub struct InboundConnection {
    pub meta: ConnectionMeta,
    pub reader: Box<dyn FrameReader>,
    pub writer: Box<dyn FrameWriter>,
    /// Optional cancellation token triggered by the transport when the physical medium disappears
    /// (for example, when a USB device is unplugged from ADB).
    pub disconnect: CancellationToken,
}

/// Pluggable transport backend interface (e.g., ADB, LAN WebSocket, Relay WSS, Bluetooth).
///
/// Third-party crates can implement this trait and register it via `ConnektHubBuilder::with_transport`.
#[async_trait]
pub trait Transport: std::any::Any + Send + Sync + 'static {
    /// Human-readable transport name for logging and diagnostics.
    fn name(&self) -> &str;

    /// Type of connection this listener accepts. A Hub configured with `with_transports`
    /// rejects custom or undeclared listeners with `InvalidArgument` before they bind or
    /// discover devices, and skips built-in listeners outside the policy.
    /// Every incoming connection still has its own metadata checked.
    fn kind(&self) -> Option<TransportKind> {
        None
    }

    /// Local physical resource shared by custom transports, for file scheduling
    /// and telemetry. Use the same identifier for drivers sharing a bottleneck.
    /// Only custom kinds can declare a group. Without one they share `custom`.
    /// Identifiers contain up to 64 ASCII letters, digits, dots, hyphens or
    /// underscores. This does not change the adapter's permissions or policy.
    fn physical_group(&self) -> Option<&str> {
        None
    }

    /// Apply product defaults after all builder options, regardless of call order.
    fn configure_app(&mut self, _app_id: &str) {}

    /// A dedicated paired listener handles mobile devices and their discovery.
    fn restrict_unpaired_lan(&mut self, _allow_lan_web: bool) {}

    /// Reserve resources before any transport starts, returning a LAN WebSocket
    /// endpoint when the listener should be advertised to connected peers.
    async fn prepare(&mut self) -> Result<Option<(std::net::SocketAddr, String)>> {
        Ok(None)
    }

    /// Runs the transport discovery/listener loop until `shutdown` is cancelled.
    async fn run(
        self: Box<Self>,
        inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: CancellationToken,
    ) -> Result<()>;
}
