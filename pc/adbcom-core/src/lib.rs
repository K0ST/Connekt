pub mod error;
pub mod hub;
pub mod protocol;
pub mod registry;
pub mod transport;

pub use error::{AdbcomError, ErrorCode, Result};
pub use hub::{
    AdbcomHub, AdbcomHubBuilder, ChannelHandle, HubConfig, HubEvent, IncomingMessage,
    IncomingRequest, IntoTargets, Targets, TrafficEvent, TrafficKind,
};
pub use protocol::{
    Frame, FrameType, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader, RouteHeader,
    TransportKind, PEER_BROADCAST, PEER_PC,
};
pub use transport::{
    AdbClient, AdbConfig, AdbDevice, AdbTransport, ConnectionMeta, DiscoveryBeacon, FrameReader,
    FrameWriter, InboundConnection, LanWsConfig, LanWsTransport, Transport,
};
