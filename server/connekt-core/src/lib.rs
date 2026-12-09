//! Embed a Connekt Hub in a Rust desktop app and connect phone clients over USB.
//!
//! ```no_run
//! use connekt_hub::ConnektHub;
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let hub = ConnektHub::create().await?;
//!     hub.channel("echo")
//!         .on_request(|req| async move { Ok(req.payload) })
//!         .await;
//!     tokio::signal::ctrl_c().await?;
//!     hub.close().await;
//!     Ok(())
//! }
//! ```
//!
//! For browser or LAN clients, configure [`ConnektHubBuilder::with_lan_ws`] or [`PairingMode::Optional`].

pub mod connection;
pub(crate) mod cpace;
pub mod error;
pub mod file;
pub mod hub;
pub(crate) mod multipath;
mod pairing;
pub mod protocol;
pub(crate) mod registry;
#[doc(hidden)]
pub mod session;
pub mod stream;
pub mod transport;
mod wireless_pairing;

pub use connection::{ConnectionInfo, PathInfo, TransportPath};
#[doc(hidden)]
pub use connection::ConnectionPolicy;
pub use error::{ConnektError, ErrorCode, Result};
pub use pairing::{
    IncomingPairingRequest, PairingCodeInfo, PairingCodeOptions, PairingConfig, PairingMethod,
    PairingMode, PairingRequestInfo, PairingRequestSubscription,
};
pub use file::{
    FileProgress, FileReceipt, FileResult, FileSaveOptions, FileSegment, FileSegmentState,
    FileSendOptions, FileStage, FileStatus, FileTargets, IncomingFile, PathTransferStats,
};
#[doc(hidden)]
pub use file::fast_fingerprint_file;
pub use hub::{
    ConnektHub, ConnektHubBuilder, ChannelHandle, HubConfig, HubEvent, IncomingMessage,
    IncomingRequest, IntoTargets, Targets, TrafficEvent, TrafficKind,
};
pub use protocol::{
    AppHeader, Frame, FrameType, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader,
    RouteHeader, TransportKind, PEER_BROADCAST, PEER_PC,
};
pub use stream::{
    InboundStream, OutboundStream, StreamMeta, DEFAULT_MAX_ACTIVE_STREAMS,
    DEFAULT_STREAM_BUFFER_CHUNKS, DEFAULT_STREAM_CHUNK_SIZE,
};
pub use transport::{
    spawn_bonjour_advertiser, AndroidUsbConfig, AndroidUsbDevice, AndroidUsbMode, AdbClient, AdbConfig, AdbDevice, AdbTransport, BonjourConfig,
    ConnectionMeta, DiscoveryBeacon, FrameReader, FrameWriter, InboundConnection, LanWsConfig,
    LanWsTransport, Transport, UsbAccessoryIdentity, UsbmuxConfig, UsbmuxTransport, CONNEKT_BONJOUR_SERVICE_TYPE,
    DEFAULT_USBMUX_PORT_END, DEFAULT_USBMUX_PORT_START,
};
