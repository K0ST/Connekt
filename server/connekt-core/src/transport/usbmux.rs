use crate::error::{ConnektError, Result};
use crate::protocol::TransportKind;
use crate::transport::{
    into_stream_frame_connection, ConnectionMeta, InboundConnection, Transport,
};
use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::io;
use std::ops::RangeInclusive;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

/// Default start of the iOS loopback TCP port range scanned over USB (`usbmuxd`).
pub const DEFAULT_USBMUX_PORT_START: u16 = 19530;

/// Default inclusive end of the iOS loopback TCP port range scanned over USB (`usbmuxd`).
pub const DEFAULT_USBMUX_PORT_END: u16 = 19539;

#[cfg(unix)]
const DEFAULT_USBMUXD_UNIX_PATH: &str = "/var/run/usbmuxd";
#[cfg(not(unix))]
const DEFAULT_USBMUXD_TCP_ADDR: &str = "127.0.0.1:27015";

const USBMUX_HEADER_LEN: usize = 16;
const USBMUX_PROTOCOL_PLIST: u32 = 1;
const USBMUX_MSG_PLIST: u32 = 8;
const MAX_USBMUX_PACKET_LEN: usize = 256 * 1024;

/// Configuration for [`UsbmuxTransport`] (iOS USB wired tunneling via host `usbmuxd`).
#[derive(Debug, Clone)]
pub struct UsbmuxConfig {
    /// Optional explicit host `usbmuxd` endpoint.
    /// Defaults to `/var/run/usbmuxd` on macOS/Linux and `127.0.0.1:27015` on Windows.
    /// Passing a `host:port` TCP address is supported on every OS (useful for testing & Docker).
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

/// Cross-platform stream connecting to host `usbmuxd` (Unix socket on macOS/Linux, TCP on Windows or custom addr).
enum UsbmuxStream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl AsyncRead for UsbmuxStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tcp(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for UsbmuxStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tcp(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_flush(cx),
            Self::Tcp(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tcp(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

async fn connect_usbmuxd(socket_addr: Option<&str>) -> io::Result<UsbmuxStream> {
    if let Some(addr) = socket_addr {
        #[cfg(unix)]
        if addr.starts_with('/') || addr.starts_with('.') {
            return Ok(UsbmuxStream::Unix(UnixStream::connect(addr).await?));
        }
        let stream = TcpStream::connect(addr).await?;
        let _ = stream.set_nodelay(true);
        return Ok(UsbmuxStream::Tcp(stream));
    }

    #[cfg(unix)]
    {
        Ok(UsbmuxStream::Unix(
            UnixStream::connect(DEFAULT_USBMUXD_UNIX_PATH).await?,
        ))
    }
    #[cfg(not(unix))]
    {
        let stream = TcpStream::connect(DEFAULT_USBMUXD_TCP_ADDR).await?;
        let _ = stream.set_nodelay(true);
        Ok(UsbmuxStream::Tcp(stream))
    }
}

/// Encodes an XML plist payload into a 16-byte little-endian `usbmuxd` packet.
fn encode_plist_packet(tag: u32, xml: &str) -> Vec<u8> {
    let body = xml.as_bytes();
    let total_len = (USBMUX_HEADER_LEN + body.len()) as u32;
    let mut buf = Vec::with_capacity(total_len as usize);
    buf.extend_from_slice(&total_len.to_le_bytes());
    buf.extend_from_slice(&USBMUX_PROTOCOL_PLIST.to_le_bytes());
    buf.extend_from_slice(&USBMUX_MSG_PLIST.to_le_bytes());
    buf.extend_from_slice(&tag.to_le_bytes());
    buf.extend_from_slice(body);
    buf
}

async fn write_plist_packet<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: u32,
    xml: &str,
) -> Result<()> {
    let packet = encode_plist_packet(tag, xml);
    writer.write_all(&packet).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_plist_packet<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<(u32, String)>> {
    let mut header = [0u8; USBMUX_HEADER_LEN];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(ConnektError::Io(e)),
    }
    let total_len = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
    let tag = u32::from_le_bytes(header[12..16].try_into().unwrap());
    if total_len < USBMUX_HEADER_LEN || total_len > MAX_USBMUX_PACKET_LEN {
        return Err(ConnektError::Protocol(format!(
            "invalid usbmuxd packet length: {total_len}"
        )));
    }
    let body_len = total_len - USBMUX_HEADER_LEN;
    let mut body = vec![0u8; body_len];
    reader.read_exact(&mut body).await?;
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok(Some((tag, text)))
}

fn build_listen_plist() -> &'static str {
    concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">",
        "<plist version=\"1.0\"><dict>",
        "<key>MessageType</key><string>Listen</string>",
        "<key>ClientVersionString</key><string>connekt</string>",
        "<key>ProgName</key><string>connekt</string>",
        "</dict></plist>"
    )
}

fn build_connect_plist(device_id: u32, port: u16) -> String {
    // Apple usbmuxd requires PortNumber in network byte order (big-endian u16) encoded as an integer.
    let port_be = u16::from_be(port);
    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">",
            "<plist version=\"1.0\"><dict>",
            "<key>MessageType</key><string>Connect</string>",
            "<key>DeviceID</key><integer>{device_id}</integer>",
            "<key>PortNumber</key><integer>{port_be}</integer>",
            "<key>ClientVersionString</key><string>connekt</string>",
            "<key>ProgName</key><string>connekt</string>",
            "</dict></plist>"
        ),
        device_id = device_id,
        port_be = port_be
    )
}

fn extract_plist_tag_value<'a>(xml: &'a str, key: &str, value_tag: &str) -> Option<&'a str> {
    let key_needle = format!("<key>{key}</key>");
    let key_pos = xml.find(&key_needle)?;
    let after_key = &xml[key_pos + key_needle.len()..];
    let open_tag = format!("<{value_tag}>");
    let close_tag = format!("</{value_tag}>");
    let trimmed = after_key.trim_start();
    if !trimmed.starts_with(&open_tag) {
        return None;
    }
    let val_start = open_tag.len();
    let val_end = trimmed[val_start..].find(&close_tag)?;
    Some(trimmed[val_start..val_start + val_end].trim())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UsbmuxEvent {
    Result(i64),
    Attached {
        device_id: u32,
        serial: String,
        connection_type: Option<String>,
    },
    Detached {
        device_id: u32,
    },
    Other,
}

fn parse_usbmux_plist(xml: &str) -> UsbmuxEvent {
    let msg_type = match extract_plist_tag_value(xml, "MessageType", "string") {
        Some(t) => t,
        None => return UsbmuxEvent::Other,
    };
    match msg_type {
        "Result" => {
            let num = extract_plist_tag_value(xml, "Number", "integer")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(-1);
            UsbmuxEvent::Result(num)
        }
        "Attached" => {
            let device_id = match extract_plist_tag_value(xml, "DeviceID", "integer")
                .and_then(|s| s.parse::<u32>().ok())
            {
                Some(id) => id,
                None => return UsbmuxEvent::Other,
            };
            let serial = extract_plist_tag_value(xml, "SerialNumber", "string")
                .unwrap_or("")
                .to_string();
            let connection_type =
                extract_plist_tag_value(xml, "ConnectionType", "string").map(str::to_string);
            UsbmuxEvent::Attached {
                device_id,
                serial,
                connection_type,
            }
        }
        "Detached" => {
            let device_id = match extract_plist_tag_value(xml, "DeviceID", "integer")
                .and_then(|s| s.parse::<u32>().ok())
            {
                Some(id) => id,
                None => return UsbmuxEvent::Other,
            };
            UsbmuxEvent::Detached { device_id }
        }
        _ => UsbmuxEvent::Other,
    }
}

struct PortReleaseGuard {
    active_ports: Arc<Mutex<HashSet<(u32, u16)>>>,
    key: (u32, u16),
}

impl Drop for PortReleaseGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.active_ports.lock() {
            set.remove(&self.key);
        }
    }
}

struct DeviceTaskHandle {
    serial: String,
    wired_usb: bool,
    cancel: CancellationToken,
}

// USB evidence belongs to one attachment on one Listen stream. Replacing the
// attachment or leaving the session (including a read error) revokes it.
impl Drop for DeviceTaskHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn dial_device_port(
    socket_addr: Option<&str>,
    device_id: u32,
    port: u16,
) -> Result<Option<UsbmuxStream>> {
    let mut stream = match tokio::time::timeout(
        Duration::from_millis(800),
        connect_usbmuxd(socket_addr),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return Ok(None),
    };

    let req = build_connect_plist(device_id, port);
    if write_plist_packet(&mut stream, 2, &req).await.is_err() {
        return Ok(None);
    }

    match tokio::time::timeout(Duration::from_millis(800), read_plist_packet(&mut stream)).await {
        Ok(Ok(Some((_, xml)))) => match parse_usbmux_plist(&xml) {
            UsbmuxEvent::Result(0) => Ok(Some(stream)),
            _ => Ok(None),
        },
        _ => Ok(None),
    }
}

async fn run_device_prober(
    config: UsbmuxConfig,
    device_id: u32,
    serial: String,
    wired_usb: bool,
    active_ports: Arc<Mutex<HashSet<(u32, u16)>>>,
    inbound_tx: mpsc::Sender<InboundConnection>,
    device_cancel: CancellationToken,
) {
    let mut ticker = tokio::time::interval(config.probe_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = device_cancel.cancelled() => break,
            _ = ticker.tick() => {
                let ports: Vec<u16> = {
                    let active = active_ports.lock().unwrap();
                    config
                        .port_range
                        .clone()
                        .filter(|p| !active.contains(&(device_id, *p)))
                        .collect()
                };
                if ports.is_empty() {
                    continue;
                }

                let mut join_set = tokio::task::JoinSet::new();
                for port in ports {
                    let addr = config.socket_addr.clone();
                    join_set.spawn(async move {
                        let res = dial_device_port(addr.as_deref(), device_id, port).await;
                        (port, res)
                    });
                }

                while let Some(joined) = join_set.join_next().await {
                    if device_cancel.is_cancelled() {
                        break;
                    }
                    let Ok((port, Ok(Some(stream)))) = joined else {
                        continue;
                    };

                    let inserted = {
                        let mut active = active_ports.lock().unwrap();
                        active.insert((device_id, port))
                    };
                    if !inserted {
                        continue;
                    }

                    let guard = Box::new(PortReleaseGuard {
                        active_ports: active_ports.clone(),
                        key: (device_id, port),
                    });
                    let meta = ConnectionMeta {
                        adb_pairing: false,
                        wired_usb,
                        transport: TransportKind::Usbmux,
                        serial: if serial.is_empty() {
                            None
                        } else {
                            Some(serial.clone())
                        },
                        remote_addr: Some(format!("usbmux://{device_id}:{port}")),
                    };
                    let conn = into_stream_frame_connection(
                        stream,
                        meta,
                        device_cancel.child_token(),
                        Some(guard),
                    );
                    info!(
                        device_id = device_id,
                        serial = %serial,
                        port = port,
                        "usbmuxd tunnel connected to iOS app"
                    );
                    tokio::select! {
                        _ = device_cancel.cancelled() => return,
                        sent = inbound_tx.send(conn) => if sent.is_err() { return; },
                    }
                }
            }
        }
    }
}

/// Transport backend accepting iOS USB connections via host `usbmuxd`.
pub struct UsbmuxTransport {
    config: UsbmuxConfig,
    fixed_ports: bool,
}

impl UsbmuxTransport {
    pub fn new(config: UsbmuxConfig) -> Self {
        Self {
            config,
            fixed_ports: false,
        }
    }

    /// Keep a user-specified port range when using a product id.
    pub fn with_fixed_ports(config: UsbmuxConfig) -> Self {
        Self {
            config,
            fixed_ports: true,
        }
    }

    pub fn config(&self) -> &UsbmuxConfig {
        &self.config
    }

    async fn run_listen_session(
        &self,
        inbound_tx: &mpsc::Sender<InboundConnection>,
        shutdown: &CancellationToken,
    ) -> Result<()> {
        let mut stream = connect_usbmuxd(self.config.socket_addr.as_deref()).await?;
        write_plist_packet(&mut stream, 1, build_listen_plist()).await?;

        let Some((_, ack_xml)) = read_plist_packet(&mut stream).await? else {
            return Err(ConnektError::Protocol(
                "usbmuxd closed before Listen response".into(),
            ));
        };
        match parse_usbmux_plist(&ack_xml) {
            UsbmuxEvent::Result(0) => {
                info!(
                    port_start = *self.config.port_range.start(),
                    port_end = *self.config.port_range.end(),
                    "connected to usbmuxd; watching for iOS USB devices"
                );
            }
            UsbmuxEvent::Result(code) => {
                return Err(ConnektError::Protocol(format!(
                    "usbmuxd Listen rejected with code {code}"
                )));
            }
            _ => {
                return Err(ConnektError::Protocol(
                    "unexpected usbmuxd Listen reply".into(),
                ));
            }
        }

        let active_ports: Arc<Mutex<HashSet<(u32, u16)>>> = Arc::new(Mutex::new(HashSet::new()));
        let mut devices: HashMap<u32, DeviceTaskHandle> = HashMap::new();

        loop {
            let next_pkt = tokio::select! {
                _ = shutdown.cancelled() => return Ok(()),
                pkt = read_plist_packet(&mut stream) => pkt?,
            };

            let Some((_, xml)) = next_pkt else {
                return Err(ConnektError::Protocol(
                    "usbmuxd Listen stream closed".into(),
                ));
            };

            match parse_usbmux_plist(&xml) {
                UsbmuxEvent::Attached {
                    device_id,
                    serial,
                    connection_type,
                } => {
                    if let Some(ref ct) = connection_type {
                        if !ct.eq_ignore_ascii_case("USB") {
                            devices.remove(&device_id);
                            debug!(
                                device_id = device_id,
                                serial = %serial,
                                connection_type = %ct,
                                "ignoring non-USB usbmuxd device"
                            );
                            continue;
                        }
                    }
                    // A repeated ID can describe a different device or lose its USB type.
                    // Keep an unchanged attachment, replace any other prober and its links.
                    let wired_usb = connection_type.is_some()
                        && self.config.socket_addr.as_deref().is_none_or(|addr| {
                            addr.starts_with('/')
                                || addr
                                    .parse::<std::net::SocketAddr>()
                                    .is_ok_and(|a| a.ip().is_loopback())
                        });
                    if devices
                        .get(&device_id)
                        .is_some_and(|dev| dev.serial == serial && dev.wired_usb == wired_usb)
                    {
                        continue;
                    }
                    info!(
                        device_id = device_id,
                        serial = %serial,
                        "iOS USB device attached"
                    );
                    let dev_cancel = shutdown.child_token();
                    let handle = DeviceTaskHandle {
                        serial: serial.clone(),
                        wired_usb,
                        cancel: dev_cancel.clone(),
                    };
                    devices.insert(device_id, handle);

                    let cfg = self.config.clone();
                    let ports = active_ports.clone();
                    let tx = inbound_tx.clone();
                    tokio::spawn(async move {
                        run_device_prober(cfg, device_id, serial, wired_usb, ports, tx, dev_cancel)
                            .await;
                    });
                }
                UsbmuxEvent::Detached { device_id } => {
                    if let Some(dev) = devices.remove(&device_id) {
                        info!(
                            device_id = device_id,
                            serial = %dev.serial,
                            "iOS USB device detached"
                        );
                    }
                }
                UsbmuxEvent::Result(_) | UsbmuxEvent::Other => {}
            }
        }
    }
}

#[async_trait]
impl Transport for UsbmuxTransport {
    fn kind(&self) -> Option<TransportKind> {
        Some(TransportKind::Usbmux)
    }

    fn configure_app(&mut self, app_id: &str) {
        if !self.fixed_ports
            && self.config.port_range == (DEFAULT_USBMUX_PORT_START..=DEFAULT_USBMUX_PORT_END)
        {
            if let Some(base) = super::app_usb_base_port(app_id) {
                self.config.port_range = (base + 1)..=(base + 10);
            }
        }
    }

    fn name(&self) -> &str {
        "usbmux"
    }

    async fn run(
        self: Box<Self>,
        inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: CancellationToken,
    ) -> Result<()> {
        let mut logged_unavailable = false;
        while !shutdown.is_cancelled() {
            match self.run_listen_session(&inbound_tx, &shutdown).await {
                Ok(()) => break,
                Err(err) => {
                    if shutdown.is_cancelled() {
                        break;
                    }
                    if !logged_unavailable {
                        warn!(error = %err, "usbmuxd unavailable; retrying in background");
                        logged_unavailable = true;
                    } else {
                        debug!(error = %err, "usbmuxd reconnect attempt failed");
                    }
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        _ = tokio::time::sleep(self.config.reconnect_interval) => {}
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{write_frame, Frame, FrameType, HelloHeader};
    use tokio::net::TcpListener;

    #[test]
    fn usbmux_defaults_and_priority_match_spec() {
        let cfg = UsbmuxConfig::default();
        assert_eq!(*cfg.port_range.start(), 19530);
        assert_eq!(*cfg.port_range.end(), 19539);
        assert_eq!(
            TransportKind::Usbmux.priority(),
            TransportKind::Adb.priority()
        );
        assert_eq!(TransportKind::Usbmux.as_str(), "usbmux");
    }

    #[test]
    fn named_usbmux_only_adjusts_the_default_port_range() {
        let mut auto = UsbmuxTransport::new(UsbmuxConfig::default());
        auto.configure_app("alpha");
        assert_eq!(auto.config.port_range, 49338..=49347);
        let mut fixed = UsbmuxTransport::with_fixed_ports(UsbmuxConfig::default());
        fixed.configure_app("alpha");
        assert_eq!(fixed.config.port_range, 19530..=19539);
        let mut custom = UsbmuxTransport::new(UsbmuxConfig {
            port_range: 49550..=49555,
            ..UsbmuxConfig::default()
        });
        custom.configure_app("alpha");
        assert_eq!(custom.config.port_range, 49550..=49555);
    }

    #[test]
    fn plist_helpers_encode_big_endian_port_and_parse_events() {
        let connect_xml = build_connect_plist(7, 19530);
        let expected_be = u16::from_be(19530).to_string();
        assert_eq!(
            extract_plist_tag_value(&connect_xml, "PortNumber", "integer"),
            Some(expected_be.as_str())
        );
        assert_eq!(
            extract_plist_tag_value(&connect_xml, "DeviceID", "integer"),
            Some("7")
        );

        let attached = r#"
            <plist version="1.0"><dict>
                <key>MessageType</key>
                <string>Attached</string>
                <key>DeviceID</key>
                <integer>42</integer>
                <key>Properties</key>
                <dict>
                    <key>ConnectionType</key>
                    <string>USB</string>
                    <key>SerialNumber</key>
                    <string>00008120-0011223344</string>
                </dict>
            </dict></plist>
        "#;
        assert_eq!(
            parse_usbmux_plist(attached),
            UsbmuxEvent::Attached {
                device_id: 42,
                serial: "00008120-0011223344".to_string(),
                connection_type: Some("USB".to_string()),
            }
        );

        let detached = "<plist><dict><key>MessageType</key><string>Detached</string><key>DeviceID</key><integer>42</integer></dict></plist>";
        assert_eq!(
            parse_usbmux_plist(detached),
            UsbmuxEvent::Detached { device_id: 42 }
        );
    }

    #[tokio::test]
    async fn attachment_changes_and_listen_errors_revoke_wired_usb() {
        async fn accept(listener: &TcpListener, expected: &str) -> TcpStream {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (tag, xml) = read_plist_packet(&mut socket).await.unwrap().unwrap();
            assert_eq!(
                extract_plist_tag_value(&xml, "MessageType", "string"),
                Some(expected)
            );
            let ok = "<dict><key>MessageType</key><string>Result</string><key>Number</key><integer>0</integer></dict>";
            write_plist_packet(&mut socket, tag, ok).await.unwrap();
            socket
        }

        async fn attach(socket: &mut TcpStream, serial: &str, kind: Option<&str>) {
            let kind = kind
                .map(|s| format!("<key>ConnectionType</key><string>{s}</string>"))
                .unwrap_or_default();
            let xml = format!("<dict><key>MessageType</key><string>Attached</string><key>DeviceID</key><integer>9</integer><key>Properties</key><dict><key>SerialNumber</key><string>{serial}</string>{kind}</dict></dict>");
            write_plist_packet(socket, 0, &xml).await.unwrap();
        }

        tokio::time::timeout(Duration::from_secs(3), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let transport = UsbmuxTransport::new(UsbmuxConfig {
                socket_addr: Some(listener.local_addr().unwrap().to_string()),
                port_range: 19530..=19530,
                probe_interval: Duration::from_millis(20),
                ..UsbmuxConfig::default()
            });
            let (tx, mut rx) = mpsc::channel(1);
            let runner = tokio::spawn(async move {
                transport
                    .run_listen_session(&tx, &CancellationToken::new())
                    .await
            });
            let mut listen = accept(&listener, "Listen").await;
            attach(&mut listen, "A", Some("USB")).await;
            // No Detached event between these announcements for the same device ID.
            for (serial, wired, next_serial, next_type) in [
                ("A", true, "B", Some("USB")),
                ("B", true, "B", None),
                ("B", false, "B", Some("USB")),
                ("B", true, "B", Some("Network")),
            ] {
                let _app = accept(&listener, "Connect").await;
                let link = rx.recv().await.unwrap();
                assert_eq!(link.meta.serial.as_deref(), Some(serial));
                assert_eq!(link.meta.wired_usb, wired);
                attach(&mut listen, next_serial, next_type).await;
                link.disconnect.cancelled().await;
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(75), listener.accept())
                    .await
                    .is_err()
            );
            attach(&mut listen, "C", Some("USB")).await;
            let _app = accept(&listener, "Connect").await;
            let link = rx.recv().await.unwrap();
            assert!(link.meta.wired_usb);
            // A malformed length returns Err, bypassing the ordinary EOF path.
            listen.write_all(&[0; USBMUX_HEADER_LEN]).await.unwrap();
            assert!(runner.await.unwrap().is_err());
            assert!(link.disconnect.is_cancelled());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn mock_usbmuxd_attaches_connects_forwards_frame_and_detaches() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (detach_tx, detach_rx) = tokio::sync::oneshot::channel::<()>();

        let server = tokio::spawn(async move {
            let mut detach_rx = Some(detach_rx);
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let drx = detach_rx.take();
                tokio::spawn(async move {
                    let Some((tag, req_xml)) = read_plist_packet(&mut sock).await.unwrap() else {
                        return;
                    };
                    let msg_type =
                        extract_plist_tag_value(&req_xml, "MessageType", "string").unwrap_or("");
                    if msg_type == "Listen" {
                        let ok = "<plist><dict><key>MessageType</key><string>Result</string><key>Number</key><integer>0</integer></dict></plist>";
                        write_plist_packet(&mut sock, tag, ok).await.unwrap();
                        let att = "<plist><dict><key>MessageType</key><string>Attached</string><key>DeviceID</key><integer>9</integer><key>Properties</key><dict><key>ConnectionType</key><string>USB</string><key>SerialNumber</key><string>IPHONE-UDID-9</string></dict></dict></plist>";
                        write_plist_packet(&mut sock, 0, att).await.unwrap();
                        if let Some(rx) = drx {
                            let _ = rx.await;
                        }
                        let det = "<plist><dict><key>MessageType</key><string>Detached</string><key>DeviceID</key><integer>9</integer></dict></plist>";
                        let _ = write_plist_packet(&mut sock, 0, det).await;
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    } else if msg_type == "Connect" {
                        let port_be: u16 =
                            extract_plist_tag_value(&req_xml, "PortNumber", "integer")
                                .unwrap()
                                .parse()
                                .unwrap();
                        let port = u16::from_be(port_be);
                        if port == 19531 {
                            let ok = "<plist><dict><key>MessageType</key><string>Result</string><key>Number</key><integer>0</integer></dict></plist>";
                            write_plist_packet(&mut sock, tag, ok).await.unwrap();
                            // Act as the iOS SDK sending a real CK v1 HELLO frame through the tunnel.
                            let hello = HelloHeader {
                                peer_id: "ios:test".to_string(),
                                device_id: "ios-dev-9".to_string(),
                                package_name: "dev.mobra.connekt.demo".to_string(),
                                app_name: "ConnektIOS".to_string(),
                                process_name: "ConnektIOS".to_string(),
                                pid: 123,
                                platform: "ios".to_string(),
                                model: "iPhone16,1".to_string(),
                                manufacturer: "Apple".to_string(),
                                os_version: "18.0".to_string(),
                                transport: TransportKind::Usbmux,
                                sdk_version: "0.2.0".to_string(),
                                session_id: String::new(),
                                caps: Vec::new(),
                                last_rx_seq: 0,
                                stream_rx_seqs: Default::default(),
                            };
                            let frame =
                                Frame::with_json_header(FrameType::Hello, &hello, &[][..]).unwrap();
                            write_frame(&mut sock, &frame).await.unwrap();
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        } else {
                            let refused = "<plist><dict><key>MessageType</key><string>Result</string><key>Number</key><integer>3</integer></dict></plist>";
                            let _ = write_plist_packet(&mut sock, tag, refused).await;
                        }
                    }
                });
            }
        });

        let transport = Box::new(UsbmuxTransport::new(UsbmuxConfig {
            socket_addr: Some(addr.to_string()),
            port_range: 19530..=19532,
            probe_interval: Duration::from_millis(80),
            reconnect_interval: Duration::from_millis(100),
        }));

        let (tx, mut rx) = mpsc::channel(8);
        let shutdown = CancellationToken::new();
        let run_shutdown = shutdown.clone();
        let runner = tokio::spawn(async move { transport.run(tx, run_shutdown).await });

        let mut conn = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conn.meta.transport, TransportKind::Usbmux);
        assert_eq!(conn.meta.serial.as_deref(), Some("IPHONE-UDID-9"));
        assert!(conn.meta.wired_usb);
        assert_eq!(conn.meta.remote_addr.as_deref(), Some("usbmux://9:19531"));

        let hello_frame = tokio::time::timeout(Duration::from_secs(2), conn.reader.read_frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(hello_frame.frame_type, FrameType::Hello);
        let parsed: HelloHeader = hello_frame.parse_header().unwrap();
        assert_eq!(parsed.platform, "ios");
        assert_eq!(parsed.peer_id, "ios:test");

        // Detaching the device must cancel the connection's disconnect token immediately.
        let _ = detach_tx.send(());
        tokio::time::timeout(Duration::from_secs(2), conn.disconnect.cancelled())
            .await
            .unwrap();

        shutdown.cancel();
        let _ = runner.await;
        server.abort();
    }
}
