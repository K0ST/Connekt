use crate::error::Result;
use tokio_util::sync::CancellationToken;
use tracing::debug;

/// Standard Bonjour / mDNS service type advertised by Connekt PC Hubs for iOS discovery.
pub const CONNEKT_BONJOUR_SERVICE_TYPE: &str = "_connekt._tcp.local.";

/// Configuration for advertising a Connekt PC Hub over Bonjour / mDNS.
#[derive(Debug, Clone)]
pub struct BonjourConfig {
    /// WebSocket port serving `/ws`.
    pub ws_port: u16,
    /// Human-readable hub display name (typically host name).
    pub hub_name: String,
    /// Candidate LAN WebSocket URLs included in TXT metadata.
    pub lan_urls: Vec<String>,
    /// mDNS service type (defaults to [`CONNEKT_BONJOUR_SERVICE_TYPE`]).
    pub service_type: String,
}

impl BonjourConfig {
    pub fn new(ws_port: u16, hub_name: impl Into<String>, lan_urls: Vec<String>) -> Self {
        Self {
            ws_port,
            hub_name: hub_name.into(),
            lan_urls,
            service_type: CONNEKT_BONJOUR_SERVICE_TYPE.to_string(),
        }
    }
}

/// Spawns a background Bonjour / mDNS advertiser until `shutdown` is cancelled.
///
/// Interface skeleton: full `mdns-sd` responder is wired in the next implementation phase
/// without changing this public contract.
pub fn spawn_bonjour_advertiser(
    config: BonjourConfig,
    shutdown: CancellationToken,
) -> Result<()> {
    tokio::spawn(async move {
        debug!(
            service_type = %config.service_type,
            ws_port = config.ws_port,
            hub_name = %config.hub_name,
            "bonjour advertiser initialized (interface skeleton awaiting mdns-sd implementation)"
        );
        shutdown.cancelled().await;
    });
    Ok(())
}
