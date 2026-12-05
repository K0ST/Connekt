use crate::error::Result;
use crate::transport::{InboundConnection, Transport};
use async_trait::async_trait;
use std::ops::RangeInclusive;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::debug;

/// Default start of the iOS loopback TCP port range scanned over USB (`usbmuxd`).
pub const DEFAULT_USBMUX_PORT_START: u16 = 19530;

/// Default inclusive end of the iOS loopback TCP port range scanned over USB (`usbmuxd`).
pub const DEFAULT_USBMUX_PORT_END: u16 = 19539;

/// Configuration for [`UsbmuxTransport`] (iOS USB wired tunneling via host `usbmuxd`).
#[derive(Debug, Clone)]
pub struct UsbmuxConfig {
    /// Optional explicit host `usbmuxd` endpoint.
    /// Defaults to `/var/run/usbmuxd` on macOS/Linux and `127.0.0.1:27015` on Windows.
    pub socket_addr: Option<String>,
    /// Inclusive localhost port range probed on attached iOS devices for multi-app coexistence.
    pub port_range: RangeInclusive<u16>,
    /// Interval between port re-probes for newly launched iOS apps on attached devices.
    pub probe_interval: Duration,
    /// Delay before retrying if host `usbmuxd` is temporarily unavailable.
    pub reconnect_interval: Duration,
}

impl Default for UsbmuxConfig {
    fn default() -> Self {
        Self {
            socket_addr: None,
            port_range: DEFAULT_USBMUX_PORT_START..=DEFAULT_USBMUX_PORT_END,
            probe_interval: Duration::from_secs(2),
            reconnect_interval: Duration::from_secs(3),
        }
    }
}

/// Transport backend accepting iOS USB connections via host `usbmuxd`.
///
/// Interface skeleton: full `usbmuxd` plist protocol & port-range probing are implemented
/// in the next phase without changing this public contract.
pub struct UsbmuxTransport {
    config: UsbmuxConfig,
}

impl UsbmuxTransport {
    pub fn new(config: UsbmuxConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &UsbmuxConfig {
        &self.config
    }
}

#[async_trait]
impl Transport for UsbmuxTransport {
    fn name(&self) -> &str {
        "usbmux"
    }

    async fn run(
        self: Box<Self>,
        _inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: CancellationToken,
    ) -> Result<()> {
        debug!(
            port_start = *self.config.port_range.start(),
            port_end = *self.config.port_range.end(),
            "usbmux transport initialized (interface skeleton awaiting usbmuxd driver implementation)"
        );
        shutdown.cancelled().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TransportKind;

    #[test]
    fn usbmux_defaults_and_priority_match_spec() {
        let cfg = UsbmuxConfig::default();
        assert_eq!(*cfg.port_range.start(), 19530);
        assert_eq!(*cfg.port_range.end(), 19539);
        assert_eq!(TransportKind::Usbmux.priority(), TransportKind::Adb.priority());
        assert_eq!(TransportKind::Usbmux.as_str(), "usbmux");
    }
}
