use crate::error::{ConnektError, Result};
use crate::protocol::TransportKind;
use crate::transport::{into_tcp_frame_connection, ConnectionMeta, InboundConnection, Transport};
use async_trait::async_trait;
use futures_util::future::join_all;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

/// Default loopback TCP port bound on each Android device via `adb reverse`.
pub const DEFAULT_DEVICE_REVERSE_PORT: u16 = 19527;

/// Configuration for [`AdbTransport`].
#[derive(Debug, Clone)]
pub struct AdbConfig {
    /// Local ADB server TCP address. Defaults to `127.0.0.1:${ANDROID_ADB_SERVER_PORT:-5037}`.
    pub adb_server_addr: String,
    /// Loopback TCP port exposed inside each Android device (`127.0.0.1:<port>`).
    pub device_reverse_port: u16,
    /// Automatically invoke `adb start-server` if the local ADB server is not running.
    pub auto_start_server: bool,
    /// Path or executable name of the `adb` binary used when `auto_start_server` is enabled.
    pub adb_binary: String,
    /// Retry interval for an unavailable ADB server or device reverse mapping.
    /// Checking live mappings uses a minimum interval of 250 ms.
    pub reconnect_interval: Duration,
}

impl Default for AdbConfig {
    fn default() -> Self {
        let port = std::env::var("ANDROID_ADB_SERVER_PORT")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "5037".to_string());
        Self {
            adb_server_addr: format!("127.0.0.1:{port}"),
            device_reverse_port: DEFAULT_DEVICE_REVERSE_PORT,
            auto_start_server: true,
            adb_binary: "adb".to_string(),
            reconnect_interval: Duration::from_secs(2),
        }
    }
}

/// Device entry parsed from ADB `host:track-devices-l` or `host:track-devices`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub state: String,
    pub product: Option<String>,
    pub model: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
    /// Only the long ADB tracker supplies evidence of a physical USB path.
    pub usb_path: Option<String>,
}

impl AdbDevice {
    pub(crate) fn wired_id(&self, local_server: bool) -> Option<u64> {
        let physical = local_server
            && self.state == "device"
            && !self.serial.contains(':')
            && !self.serial.starts_with("emulator-")
            && !self.serial.contains("_adb-tls-")
            && self.usb_path.as_deref().is_some_and(|path| {
                path.split(['-', '.'])
                    .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
            });
        if !physical {
            return None;
        }
        self.transport_id
            .as_deref()?
            .parse()
            .ok()
            .filter(|n| *n > 0)
    }
}

/// Low-level async client speaking the official ADB server socket protocol (`127.0.0.1:5037`).
#[derive(Debug, Clone)]
pub struct AdbClient {
    server_addr: String,
    wired_id: Option<u64>,
}

impl AdbClient {
    pub fn new(server_addr: impl Into<String>) -> Self {
        Self {
            server_addr: server_addr.into(),
            wired_id: None,
        }
    }

    // A serial may be reused. Bind reverse setup, checks and cleanup to the
    // exact transport that the local tracker identified as a cable.
    fn for_bridge(&self, wired_id: Option<u64>) -> Self {
        Self {
            server_addr: self.server_addr.clone(),
            wired_id,
        }
    }

    async fn select(&self, stream: &mut TcpStream, serial: &str) -> Result<()> {
        let selector = match self.wired_id {
            Some(id) => format!("host:transport-id:{id}"),
            None => format!("host:transport:{serial}"),
        };
        Self::send_command(stream, &selector).await
    }

    /// Encodes a command using the 4-byte ASCII hexadecimal length prefix.
    pub fn encode_request(cmd: &str) -> Result<Vec<u8>> {
        if cmd.len() > 0xFFFF {
            return Err(ConnektError::Adb(format!(
                "ADB command too long: {} bytes",
                cmd.len()
            )));
        }
        Ok(format!("{:04x}{}", cmd.len(), cmd).into_bytes())
    }

    /// Sends a length-prefixed command and checks for the 4-byte `OKAY` / `FAIL` response.
    pub async fn send_command(stream: &mut TcpStream, cmd: &str) -> Result<()> {
        let wire = Self::encode_request(cmd)?;
        stream.write_all(&wire).await?;
        stream.flush().await?;
        Self::read_status(stream).await
    }

    /// Reads the 4-byte ADB status (`OKAY` or `FAIL` + length-prefixed error message).
    pub async fn read_status(stream: &mut TcpStream) -> Result<()> {
        let mut status = [0u8; 4];
        stream.read_exact(&mut status).await?;
        match &status {
            b"OKAY" => Ok(()),
            b"FAIL" => {
                let reason = Self::read_length_prefixed(stream)
                    .await?
                    .unwrap_or_else(|| "unknown ADB error".to_string());
                Err(ConnektError::Adb(reason))
            }
            other => Err(ConnektError::Adb(format!(
                "unexpected ADB status bytes: {:02x?}",
                other
            ))),
        }
    }

    /// Reads a 4-hex-digit length-prefixed UTF-8 payload.
    /// Returns `Ok(None)` on clean EOF at the start of the 4-byte length prefix.
    pub async fn read_length_prefixed(stream: &mut TcpStream) -> Result<Option<String>> {
        let mut len_buf = [0u8; 4];
        let mut read_so_far = 0usize;
        while read_so_far < 4 {
            let n = stream.read(&mut len_buf[read_so_far..]).await?;
            if n == 0 {
                if read_so_far == 0 {
                    return Ok(None);
                }
                return Err(ConnektError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "truncated ADB length prefix",
                )));
            }
            read_so_far += n;
        }

        let len_str = std::str::from_utf8(&len_buf)
            .map_err(|e| ConnektError::Adb(format!("invalid UTF-8 ADB length: {e}")))?;
        let payload_len = usize::from_str_radix(len_str, 16)
            .map_err(|e| ConnektError::Adb(format!("invalid hex ADB length '{len_str}': {e}")))?;

        if payload_len == 0 {
            return Ok(Some(String::new()));
        }

        let mut body = vec![0u8; payload_len];
        stream.read_exact(&mut body).await?;
        let text = String::from_utf8(body)
            .map_err(|e| ConnektError::Adb(format!("invalid UTF-8 ADB payload: {e}")))?;
        Ok(Some(text))
    }

    /// Parses the textual payload pushed by `host:track-devices-l` or `host:track-devices`.
    pub fn parse_track_devices(payload: &str) -> Vec<AdbDevice> {
        let mut devices = Vec::new();
        for raw_line in payload.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(serial) = parts.next() else {
                continue;
            };
            let Some(state) = parts.next() else {
                continue;
            };
            let mut product = None;
            let mut model = None;
            let mut device = None;
            let mut transport_id = None;
            let mut usb_path = None;
            for kv in parts {
                if let Some((k, v)) = kv.split_once(':') {
                    match k {
                        "usb" if !v.is_empty() => usb_path = Some(v.to_owned()),
                        "product" => product = Some(v.to_string()),
                        "model" => model = Some(v.to_string()),
                        "device" => device = Some(v.to_string()),
                        "transport_id" => transport_id = Some(v.to_string()),
                        _ => {}
                    }
                }
            }
            devices.push(AdbDevice {
                serial: serial.to_string(),
                state: state.to_string(),
                product,
                model,
                device,
                transport_id,
                usb_path,
            });
        }
        devices
    }

    /// Opens a persistent `host:track-devices-l` stream (falling back to `host:track-devices`).
    pub async fn open_track_devices(&self) -> Result<TcpStream> {
        let mut stream = TcpStream::connect(&self.server_addr).await?;
        match Self::send_command(&mut stream, "host:track-devices-l").await {
            Ok(()) => Ok(stream),
            Err(ConnektError::Adb(err)) => {
                debug!("host:track-devices-l rejected ({err}), falling back to host:track-devices");
                let mut fallback = TcpStream::connect(&self.server_addr).await?;
                Self::send_command(&mut fallback, "host:track-devices").await?;
                Ok(fallback)
            }
            Err(other) => Err(other),
        }
    }

    /// Sets up `reverse:forward:tcp:<device_port>;tcp:<local_port>` on a specific device,
    /// reading BOTH the host-side `OKAY/FAIL` and the device-side `adbd` `OKAY/FAIL` status.
    pub async fn setup_reverse(
        &self,
        serial: &str,
        device_port: u16,
        local_port: u16,
    ) -> Result<()> {
        self.send_reverse_command(
            serial,
            &format!("reverse:forward:tcp:{device_port};tcp:{local_port}"),
            true,
        )
        .await
    }

    /// Sets up `reverse:forward:norebind:tcp:<device_port>;tcp:<local_port>` on a specific device,
    /// failing with an ADB error if another mapping already owns `device_port`.
    pub async fn setup_reverse_norebind(
        &self,
        serial: &str,
        device_port: u16,
        local_port: u16,
    ) -> Result<()> {
        self.send_reverse_command(
            serial,
            &format!("reverse:forward:norebind:tcp:{device_port};tcp:{local_port}"),
            true,
        )
        .await
    }

    /// Removes `reverse:killforward:tcp:<device_port>` on a specific device, checking both
    /// host-side and device-side status responses.
    pub async fn remove_reverse(&self, serial: &str, device_port: u16) -> Result<()> {
        self.send_reverse_command(
            serial,
            &format!("reverse:killforward:tcp:{device_port}"),
            false,
        )
        .await
    }

    /// Lists active reverse port mappings on `serial` as `(remote_spec, local_spec)` pairs
    /// (e.g. `("tcp:19527", "tcp:55085")`).
    pub async fn list_reverses(&self, serial: &str) -> Result<Vec<(String, String)>> {
        let mut stream = TcpStream::connect(&self.server_addr).await?;
        self.select(&mut stream, serial).await?;
        Self::send_command(&mut stream, "reverse:list-forward").await?;
        let payload = Self::read_length_prefixed(&mut stream)
            .await?
            .unwrap_or_default();
        Ok(Self::parse_reverse_list(&payload))
    }

    /// Parses the output of `reverse:list-forward` (`<transport> <remote> <local>` per line).
    pub fn parse_reverse_list(payload: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for raw_line in payload.lines() {
            let mut parts = raw_line.split_whitespace();
            let _transport = parts.next();
            if let (Some(remote), Some(local)) = (parts.next(), parts.next()) {
                out.push((remote.to_string(), local.to_string()));
            }
        }
        out
    }

    async fn send_reverse_command(
        &self,
        serial: &str,
        cmd: &str,
        read_optional_port_reply: bool,
    ) -> Result<()> {
        let mut stream = TcpStream::connect(&self.server_addr).await?;
        self.select(&mut stream, serial).await?;
        // 1st status: host ADB server accepted forwarding the command to `adbd`.
        Self::send_command(&mut stream, cmd).await?;
        // 2nd status: device-side `adbd` reports actual bind / killforward result (`OKAY` or `FAIL`).
        Self::read_status(&mut stream).await?;
        if read_optional_port_reply {
            // Modern adbd optionally sends a length-prefixed bound port string after 2nd OKAY.
            let _ = tokio::time::timeout(
                Duration::from_millis(50),
                Self::read_length_prefixed(&mut stream),
            )
            .await;
        }
        Ok(())
    }
}

struct DeviceBridge {
    wired_id: Option<u64>,
    local_port: u16,
    pairing_port: Option<u16>,
    cancel: CancellationToken,
}

// ADB cannot atomically "replace/remove only if the old target is still X".
// Serialize each device-side mapping across Hub processes, even when they use
// different aliases for the same ADB server. Keep the empty lock file in place:
// unlinking it would let another process lock a different inode while we own it.
async fn lock_reverse_mapping(serial: &str, port: u16) -> Result<std::fs::File> {
    let key = serial.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    let path = std::env::temp_dir().join(format!("connekt-adb-{key:016x}-{port}.lock"));
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .await?
        .into_std()
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(err) => return Err(std::io::Error::from(err).into()),
        }
    }
}

/// Default ADB transport implementation using direct `127.0.0.1:5037` protocol + per-device reverse bridges.
pub struct AdbTransport {
    config: AdbConfig,
    fixed_port: bool,
}

impl AdbTransport {
    pub(crate) fn server_addr(&self) -> &str {
        &self.config.adb_server_addr
    }

    pub fn new(config: AdbConfig) -> Self {
        Self {
            config,
            fixed_port: false,
        }
    }

    /// Keep an explicitly requested port, even when it equals the unscoped default.
    pub fn with_fixed_port(config: AdbConfig) -> Self {
        Self {
            config,
            fixed_port: true,
        }
    }

    async fn try_start_adb_server(&self) {
        if !self.config.auto_start_server {
            return;
        }
        info!(
            binary = %self.config.adb_binary,
            "ADB server not reachable; attempting `adb start-server`"
        );
        match Command::new(&self.config.adb_binary)
            .arg("start-server")
            .output()
            .await
        {
            Ok(out) if out.status.success() => {
                info!("`adb start-server` succeeded");
            }
            Ok(out) => {
                warn!(
                    status = ?out.status.code(),
                    stderr = %String::from_utf8_lossy(&out.stderr).trim(),
                    "`adb start-server` exited with error"
                );
            }
            Err(err) => {
                warn!(error = %err, "failed to spawn `adb start-server`");
            }
        }
    }

    async fn sync_devices(
        &self,
        client: &AdbClient,
        online_serials: &HashMap<String, Option<u64>>,
        active: &mut HashMap<String, DeviceBridge>,
        unavailable: &mut HashSet<String>,
        inbound_tx: &mpsc::Sender<InboundConnection>,
        shutdown: &CancellationToken,
    ) {
        unavailable.retain(|serial| online_serials.contains_key(serial));
        active.retain(|serial, bridge| {
            // A bridge must never retain wired status after the tracker loses proof.
            let online = online_serials.get(serial) == Some(&bridge.wired_id);
            if !online {
                info!(
                    serial = %serial,
                    local_port = bridge.local_port,
                    "ADB device disconnected; tearing down reverse bridge"
                );
                bridge.cancel.cancel();
            }
            online
        });

        // A stalled adbd must not delay other devices. Keep a working listener on
        // transient errors: existing app sockets can outlive the reverse mapping.
        let checks = online_serials.iter().map(|(serial, &wired_id)| {
            let client = client.for_bridge(wired_id);
            let port = active
                .get(serial)
                .filter(|bridge| !bridge.cancel.is_cancelled())
                .map(|bridge| (bridge.local_port, bridge.pairing_port));
            async move {
                let check = async {
                    if let Some((local_port, pairing_port)) = port {
                        self.check_reverse(&client, serial, local_port, pairing_port)
                            .await?;
                        Ok(None)
                    } else {
                        self.provision_device_bridge(&client, serial, inbound_tx.clone(), shutdown)
                            .await
                            .map(Some)
                    }
                };
                let timeout = Duration::from_secs(1);
                let result = tokio::time::timeout(timeout, check)
                    .await
                    .unwrap_or(Err(ConnektError::Timeout(timeout)));
                (serial, result)
            }
        });
        for (serial, result) in join_all(checks).await {
            if result.is_ok() {
                unavailable.remove(serial);
            }
            match result {
                Ok(Some(bridge)) => {
                    info!(
                        serial = %serial,
                        device_port = self.config.device_reverse_port,
                        local_port = bridge.local_port,
                        "ADB reverse bridge ready"
                    );
                    active.insert(serial.clone(), bridge);
                }
                Ok(None) => {}
                Err(err) if !unavailable.contains(serial) => {
                    unavailable.insert(serial.clone());
                    warn!(serial = %serial, error = %err, "ADB reverse bridge unavailable; will retry");
                }
                Err(err) => debug!(serial = %serial, error = %err, "retrying ADB reverse bridge"),
            }
        }
    }

    fn pairing_remote(&self) -> String {
        format!(
            "localabstract:connekt.usb.{}",
            self.config.device_reverse_port
        )
    }

    async fn check_reverse(
        &self,
        client: &AdbClient,
        serial: &str,
        local_port: u16,
        pairing_port: Option<u16>,
    ) -> Result<()> {
        let mappings = client.list_reverses(serial).await?;
        let tcp_remote = format!("tcp:{}", self.config.device_reverse_port);
        if !mappings.contains(&(tcp_remote.clone(), format!("tcp:{local_port}"))) {
            self.install_reverse(client, serial, &tcp_remote, local_port)
                .await?;
        }
        if let Some(port) = pairing_port {
            let remote = self.pairing_remote();
            if !mappings.contains(&(remote.clone(), format!("tcp:{port}"))) {
                self.install_reverse(client, serial, &remote, port).await?;
            }
        }
        Ok(())
    }

    async fn provision_device_bridge(
        &self,
        client: &AdbClient,
        serial: &str,
        inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: &CancellationToken,
    ) -> Result<DeviceBridge> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local_port = listener.local_addr()?.port();
        let pairing_listener = if client.wired_id.is_some() {
            Some(TcpListener::bind("127.0.0.1:0").await?)
        } else {
            None
        };
        let pairing_port = pairing_listener
            .as_ref()
            .map(TcpListener::local_addr)
            .transpose()?
            .map(|addr| addr.port());
        self.install_reverse(
            client,
            serial,
            &format!("tcp:{}", self.config.device_reverse_port),
            local_port,
        )
        .await?;
        if let Some(port) = pairing_port {
            // Vendor adbd versions can reject localabstract. Preserve the ordinary USB data link.
            if let Err(error) = self
                .install_reverse(client, serial, &self.pairing_remote(), port)
                .await
            {
                debug!(serial, %error, "ADB pairing endpoint unavailable; retrying with live data bridge");
            }
        }

        let cancel = shutdown.child_token();
        if let Some(pairing_listener) = pairing_listener {
            Self::accept_bridge(
                pairing_listener,
                serial.to_owned(),
                client.wired_id,
                true,
                inbound_tx.clone(),
                cancel.clone(),
            );
        }
        Self::accept_bridge(
            listener,
            serial.to_owned(),
            client.wired_id,
            false,
            inbound_tx,
            cancel.clone(),
        );
        Ok(DeviceBridge {
            local_port,
            pairing_port,
            cancel,
            wired_id: client.wired_id,
        })
    }

    fn accept_bridge(
        listener: TcpListener,
        serial_owned: String,
        wired_id: Option<u64>,
        adb_pairing: bool,
        inbound_tx: mpsc::Sender<InboundConnection>,
        task_cancel: CancellationToken,
    ) {
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => {
                        debug!(serial = %serial_owned, "ADB device accept loop stopped");
                        break;
                    }
                    accept_res = listener.accept() => {
                        match accept_res {
                            Ok((stream, addr)) => {
                                let meta = ConnectionMeta {
                                    wired_usb: wired_id.is_some(),
                                    adb_pairing,
                                    transport: TransportKind::Adb,
                                    serial: Some(serial_owned.clone()),
                                    remote_addr: Some(addr.to_string()),
                                };
                                let conn = into_tcp_frame_connection(stream, meta, task_cancel.clone());
                                tokio::select! {
                                    _ = task_cancel.cancelled() => break,
                                    result = inbound_tx.send(conn) => if result.is_err() { break; },
                                }
                            }
                            Err(err) => {
                                warn!(serial = %serial_owned, error = %err, "ADB bridge accept failed");
                                break;
                            }
                        }
                    }
                }
            }
            // An accept error must not leave a dead listener in the active map.
            task_cancel.cancel();
        });
    }

    async fn install_reverse(
        &self,
        client: &AdbClient,
        serial: &str,
        remote_spec: &str,
        local_port: u16,
    ) -> Result<()> {
        let device_port = self.config.device_reverse_port;
        let _mapping_guard = lock_reverse_mapping(serial, device_port).await?;

        // First attempt `norebind` so we never silently hijack another live Hub instance's port.
        if let Err(norebind_err) = client
            .send_reverse_command(
                serial,
                &format!("reverse:forward:norebind:{remote_spec};tcp:{local_port}"),
                true,
            )
            .await
        {
            let existing_local = client.list_reverses(serial).await.ok().and_then(|list| {
                list.into_iter()
                    .find(|(remote, _)| remote == remote_spec)
                    .map(|(_, local)| local)
            });

            match existing_local {
                Some(local_spec) => {
                    let existing_port = local_spec
                        .strip_prefix("tcp:")
                        .and_then(|p| p.parse::<u16>().ok());
                    // A timeout, an unsupported endpoint, or a transient resource
                    // error is not proof that another Hub has stopped listening.
                    let definitely_stale = match existing_port {
                        Some(port) => matches!(
                            tokio::time::timeout(
                                Duration::from_millis(150),
                                TcpStream::connect(("127.0.0.1", port)),
                            )
                            .await,
                            Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused
                        ),
                        None => false,
                    };
                    if !definitely_stale {
                        return Err(ConnektError::Adb(format!(
                            "device reverse port {remote_spec} on {serial} is already owned by {local_spec}"
                        )));
                    }
                    // Previous owner is gone (stale mapping after crash); safely rebind to us.
                    debug!(
                        serial = %serial,
                        device_port,
                        stale_local = %local_spec,
                        "reclaiming stale ADB reverse mapping"
                    );
                    client
                        .send_reverse_command(
                            serial,
                            &format!("reverse:forward:{remote_spec};tcp:{local_port}"),
                            true,
                        )
                        .await?;
                }
                None => {
                    // Genuine device bind failure (no conflicting reverse entry); surface error.
                    return Err(norebind_err);
                }
            }
        }

        Ok(())
    }

    async fn cleanup_all_bridges(
        &self,
        client: &AdbClient,
        active: &mut HashMap<String, DeviceBridge>,
        remove_remote_reverse: bool,
    ) {
        let remote_spec = format!("tcp:{}", self.config.device_reverse_port);
        let cleanup = active.drain().map(|(serial, bridge)| {
            let remote_spec = &remote_spec;
            let client = client.for_bridge(bridge.wired_id);
            async move {
                bridge.cancel.cancel();
                if !remove_remote_reverse {
                    return;
                }
                let Ok(_mapping_guard) =
                    lock_reverse_mapping(&serial, self.config.device_reverse_port).await
                else {
                    return;
                };
                let Ok(Ok(mappings)) =
                    tokio::time::timeout(Duration::from_millis(500), client.list_reverses(&serial))
                        .await
                else {
                    return;
                };
                let mut expected =
                    vec![(remote_spec.clone(), format!("tcp:{}", bridge.local_port))];
                if let Some(port) = bridge.pairing_port {
                    expected.push((self.pairing_remote(), format!("tcp:{port}")));
                }
                for (remote, local) in expected {
                    if mappings.iter().any(|(r, l)| r == &remote && l == &local) {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(500),
                            client.send_reverse_command(
                                &serial,
                                &format!("reverse:killforward:{remote}"),
                                false,
                            ),
                        )
                        .await;
                    }
                }
            }
        });
        join_all(cleanup).await;
    }
}

impl Default for AdbTransport {
    fn default() -> Self {
        Self::new(AdbConfig::default())
    }
}

#[async_trait]
impl Transport for AdbTransport {
    fn kind(&self) -> Option<TransportKind> {
        Some(TransportKind::Adb)
    }

    fn configure_app(&mut self, app_id: &str) {
        if !self.fixed_port && self.config.device_reverse_port == DEFAULT_DEVICE_REVERSE_PORT {
            if let Some(port) = super::app_usb_base_port(app_id) {
                self.config.device_reverse_port = port;
            }
        }
    }

    fn name(&self) -> &str {
        "adb"
    }

    async fn run(
        self: Box<Self>,
        inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: CancellationToken,
    ) -> Result<()> {
        let client = AdbClient::new(self.config.adb_server_addr.clone());
        let mut active: HashMap<String, DeviceBridge> = HashMap::new();
        let mut tried_auto_start = false;

        loop {
            if shutdown.is_cancelled() {
                break;
            }

            let connect_timeout = Duration::from_secs(3);
            let opened = tokio::select! {
                _ = shutdown.cancelled() => break,
                result = tokio::time::timeout(connect_timeout, client.open_track_devices()) => {
                    result.unwrap_or(Err(ConnektError::Timeout(connect_timeout)))
                }
            };
            let mut track_stream = match opened {
                Ok(s) => {
                    tried_auto_start = false;
                    info!(addr = %self.config.adb_server_addr, "connected to ADB server");
                    s
                }
                Err(ConnektError::Io(ref io_err))
                    if io_err.kind() == std::io::ErrorKind::ConnectionRefused
                        && !tried_auto_start =>
                {
                    tried_auto_start = true;
                    self.try_start_adb_server().await;
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_millis(500)) => continue,
                    }
                }
                Err(err) => {
                    warn!(
                        addr = %self.config.adb_server_addr,
                        error = %err,
                        "failed to connect to ADB server; retrying"
                    );
                    self.cleanup_all_bridges(&client, &mut active, false).await;
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        _ = tokio::time::sleep(self.config.reconnect_interval) => continue,
                    }
                }
            };

            let mut online = HashMap::new();
            let local_server = track_stream
                .peer_addr()
                .is_ok_and(|addr| addr.ip().is_loopback());
            let mut unavailable = HashSet::new();
            let retry = self
                .config
                .reconnect_interval
                .max(Duration::from_millis(250));
            loop {
                // track-devices does not report changes to reverse mappings. Keep
                // the same read across checks: it may have consumed part of a frame.
                let next = AdbClient::read_length_prefixed(&mut track_stream);
                tokio::pin!(next);
                let update = loop {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => {
                            self.cleanup_all_bridges(&client, &mut active, true).await;
                            return Ok(());
                        }
                        result = &mut next => break result,
                        _ = tokio::time::sleep(retry), if !online.is_empty() => {
                            self.sync_devices(
                                &client, &online, &mut active, &mut unavailable, &inbound_tx, &shutdown,
                            ).await;
                        }
                    }
                };
                match update {
                    Ok(Some(payload)) => {
                        online = AdbClient::parse_track_devices(&payload)
                            .into_iter()
                            .filter(|device| device.state == "device")
                            .map(|device| {
                                let verified = device.wired_id(local_server);
                                (device.serial, verified)
                            })
                            .collect();
                        self.sync_devices(
                            &client,
                            &online,
                            &mut active,
                            &mut unavailable,
                            &inbound_tx,
                            &shutdown,
                        )
                        .await;
                    }
                    Ok(None) => {
                        warn!("ADB server closed track-devices stream; reconnecting");
                        break;
                    }
                    Err(err) => {
                        warn!(error = %err, "ADB track-devices read error; reconnecting");
                        break;
                    }
                }
            }
            self.cleanup_all_bridges(&client, &mut active, false).await;

            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(self.config.reconnect_interval) => {}
            }
        }

        self.cleanup_all_bridges(&client, &mut active, true).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Frame, FrameType};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[test]
    fn encodes_adb_commands_with_hex_length() {
        assert_eq!(
            AdbClient::encode_request("host:track-devices-l").unwrap(),
            b"0014host:track-devices-l"
        );
        assert_eq!(
            AdbClient::encode_request("host:transport:AAA").unwrap(),
            b"0012host:transport:AAA"
        );
    }

    #[test]
    fn physical_usb_requires_local_tracker_evidence() {
        let verified = |line: &str, local| {
            AdbClient::parse_track_devices(line)[0]
                .wired_id(local)
                .is_some()
        };
        assert!(verified("SER device usb:0-1.2 transport_id:7", true));
        assert!(!verified("SER device usb:0-1.2 transport_id:7", false));
        for line in [
            "SER device",
            "SER device usb:0-1",
            "SER device usb:0-1 transport_id:0",
            "SER device usb:0-1 transport_id:invalid",
            "SER device transport_id:3",
            "SER device usb: transport_id:7",
            "SER device usb:unknown transport_id:7",
            "SER device usb:0--1 transport_id:7",
            "SER offline usb:0-1 transport_id:7",
            "emulator-5554 device usb:0-1 transport_id:7",
            "10.0.0.1:5555 device usb:0-1 transport_id:7",
            "adb-ABC._adb-tls-connect._tcp device usb:0-1 transport_id:7",
        ] {
            assert!(!verified(line, true), "{line}");
        }
    }

    #[test]
    fn parses_track_devices_long_and_short_formats() {
        let long_payload = "\
emulator-5554          device product:sdk_gphone64 model:Pixel_8 device:emu64a transport_id:1\n\
R5CT1234567            unauthorized transport_id:2\n";
        let parsed = AdbClient::parse_track_devices(long_payload);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].serial, "emulator-5554");
        assert_eq!(parsed[0].state, "device");
        assert_eq!(parsed[0].model.as_deref(), Some("Pixel_8"));
        assert_eq!(parsed[0].transport_id.as_deref(), Some("1"));
        assert_eq!(parsed[1].serial, "R5CT1234567");
        assert_eq!(parsed[1].state, "unauthorized");

        let short_payload = "AAA\tdevice\nBBB\toffline\n";
        let short = AdbClient::parse_track_devices(short_payload);
        assert_eq!(short.len(), 2);
        assert_eq!(short[0].serial, "AAA");
        assert_eq!(short[0].state, "device");
        assert_eq!(short[1].serial, "BBB");
        assert_eq!(short[1].state, "offline");
    }

    /// Verifies end-to-end `AdbTransport` behavior against an in-process mock ADB server:
    /// device discovery -> reverse port allocation -> multiple apps connecting -> device unplug cleanup.
    #[tokio::test]
    async fn mock_adb_server_provisions_reverse_and_accepts_multi_app() {
        let mock_adb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_adb_addr = mock_adb_listener.local_addr().unwrap();

        let (reverse_port_tx, reverse_port_rx) = tokio::sync::oneshot::channel::<(String, u16)>();
        let reverse_port_tx = Arc::new(Mutex::new(Some(reverse_port_tx)));
        let (pair_tx, pair_rx) = tokio::sync::oneshot::channel::<u16>();
        let pair_tx = Arc::new(Mutex::new(Some(pair_tx)));
        let (unplug_tx, unplug_rx) = tokio::sync::oneshot::channel::<()>();
        let unplug_rx = Arc::new(Mutex::new(Some(unplug_rx)));

        // Spawn mock ADB server on loopback.
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = mock_adb_listener.accept().await else {
                    break;
                };
                let reverse_port_tx = reverse_port_tx.clone();
                let unplug_rx = unplug_rx.clone();
                let pair_tx = pair_tx.clone();
                tokio::spawn(async move {
                    let Some(cmd) = AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                    else {
                        return;
                    };
                    if cmd == "host:track-devices-l" {
                        sock.write_all(b"OKAY").await.unwrap();
                        let list = "SER-001 device usb:0-1.2 model:TestPhone transport_id:1\n";
                        let msg = format!("{:04x}{}", list.len(), list);
                        sock.write_all(msg.as_bytes()).await.unwrap();
                        sock.flush().await.unwrap();

                        // Wait until test triggers unplug, then push empty list.
                        if let Some(rx) = unplug_rx.lock().await.take() {
                            let _ = rx.await;
                            let _ = sock.write_all(b"0000").await;
                            let _ = sock.flush().await;
                        }
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else if cmd == "host:transport-id:1" {
                        sock.write_all(b"OKAY").await.unwrap();
                        let Some(next_cmd) =
                            AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                        else {
                            return;
                        };
                        if let Some(rest) = next_cmd
                            .strip_prefix("reverse:forward:norebind:tcp:19527;tcp:")
                            .or_else(|| next_cmd.strip_prefix("reverse:forward:tcp:19527;tcp:"))
                        {
                            // Real ADB replies host OKAY + device OKAY + length-prefixed bound port.
                            sock.write_all(b"OKAYOKAY000519527").await.unwrap();
                            let pc_port: u16 = rest.parse().unwrap();
                            if let Some(tx) = reverse_port_tx.lock().await.take() {
                                let _ = tx.send((cmd, pc_port));
                            }
                        } else if let Some(port) = next_cmd.strip_prefix(
                            "reverse:forward:norebind:localabstract:connekt.usb.19527;tcp:",
                        ) {
                            sock.write_all(b"OKAYOKAY").await.unwrap();
                            if let Some(tx) = pair_tx.lock().await.take() {
                                let _ = tx.send(port.parse().unwrap());
                            }
                        } else if next_cmd == "reverse:list-forward" {
                            sock.write_all(b"OKAY0000").await.unwrap();
                        } else if next_cmd.starts_with("reverse:killforward:") {
                            sock.write_all(b"OKAYOKAY").await.unwrap();
                        } else {
                            sock.write_all(b"OKAY").await.unwrap();
                        }
                    }
                });
            }
        });

        let transport = Box::new(AdbTransport::new(AdbConfig {
            adb_server_addr: mock_adb_addr.to_string(),
            device_reverse_port: 19527,
            auto_start_server: false,
            adb_binary: "adb".into(),
            reconnect_interval: Duration::from_millis(100),
        }));

        let (inbound_tx, mut inbound_rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();
        let transport_shutdown = shutdown.clone();
        let transport_handle = tokio::spawn(async move {
            let _ = transport.run(inbound_tx, transport_shutdown).await;
        });

        // 1. Wait for mock ADB server to receive `reverse:forward:tcp:19527;tcp:<pc_port>`.
        let (selector, pc_port) = tokio::time::timeout(Duration::from_secs(2), reverse_port_rx)
            .await
            .expect("timed out waiting for reverse command")
            .unwrap();
        assert_eq!(selector, "host:transport-id:1");

        // 2. Simulate TWO different Android apps connecting concurrently through the reverse bridge.
        let mut app1 = TcpStream::connect(("127.0.0.1", pc_port)).await.unwrap();
        let mut app2 = TcpStream::connect(("127.0.0.1", pc_port)).await.unwrap();

        let mut conn1 = tokio::time::timeout(Duration::from_secs(2), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let mut conn2 = tokio::time::timeout(Duration::from_secs(2), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(conn1.meta.transport, TransportKind::Adb);
        assert_eq!(conn1.meta.serial.as_deref(), Some("SER-001"));
        assert_eq!(conn2.meta.serial.as_deref(), Some("SER-001"));
        assert!(conn1.meta.wired_usb && conn2.meta.wired_usb);

        assert!(!conn1.meta.adb_pairing && !conn2.meta.adb_pairing);
        let pair_port = tokio::time::timeout(Duration::from_secs(2), pair_rx)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(pair_port, pc_port);
        let _confirmed = TcpStream::connect(("127.0.0.1", pair_port)).await.unwrap();
        let confirmed = tokio::time::timeout(Duration::from_secs(2), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(confirmed.meta.adb_pairing && confirmed.meta.wired_usb);

        // Verify frames flow cleanly on both connections.
        crate::protocol::write_frame(&mut app1, &Frame::new(FrameType::Ping))
            .await
            .unwrap();
        crate::protocol::write_frame(&mut app2, &Frame::new(FrameType::Pong))
            .await
            .unwrap();
        assert_eq!(
            conn1.reader.read_frame().await.unwrap().unwrap().frame_type,
            FrameType::Ping
        );
        assert_eq!(
            conn2.reader.read_frame().await.unwrap().unwrap().frame_type,
            FrameType::Pong
        );

        // 3. Simulate USB unplug -> both connections' disconnect tokens should cancel promptly.
        unplug_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), conn1.disconnect.cancelled())
            .await
            .expect("conn1 disconnect token should cancel on unplug");
        assert!(conn2.disconnect.is_cancelled());

        shutdown.cancel();
        let _ = transport_handle.await;
    }

    /// Verifies fallback from `host:track-devices-l` (FAIL) to `host:track-devices` and
    /// distinct reverse bridges provisioned concurrently for two independent devices.
    #[tokio::test]
    async fn track_devices_fallback_and_multi_device_isolation() {
        let mock_adb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_adb_addr = mock_adb_listener.local_addr().unwrap();

        let (ports_tx, mut ports_rx) = mpsc::channel::<(String, u16)>(8);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = mock_adb_listener.accept().await else {
                    break;
                };
                let ports_tx = ports_tx.clone();
                tokio::spawn(async move {
                    let Some(cmd) = AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                    else {
                        return;
                    };
                    if cmd == "host:track-devices-l" {
                        // Simulate legacy ADB server rejecting `-l`.
                        let reason = "unknown host service";
                        let fail = format!("FAIL{:04x}{}", reason.len(), reason);
                        let _ = sock.write_all(fail.as_bytes()).await;
                    } else if cmd == "host:track-devices" {
                        sock.write_all(b"OKAY").await.unwrap();
                        let list = "DEV-A\tdevice\nDEV-B\tdevice\n";
                        let msg = format!("{:04x}{}", list.len(), list);
                        sock.write_all(msg.as_bytes()).await.unwrap();
                        sock.flush().await.unwrap();
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else if let Some(serial) = cmd.strip_prefix("host:transport:") {
                        sock.write_all(b"OKAY").await.unwrap();
                        let Some(next_cmd) =
                            AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                        else {
                            return;
                        };
                        if let Some(rest) = next_cmd
                            .strip_prefix("reverse:forward:norebind:tcp:19527;tcp:")
                            .or_else(|| next_cmd.strip_prefix("reverse:forward:tcp:19527;tcp:"))
                        {
                            sock.write_all(b"OKAYOKAY000519527").await.unwrap();
                            let pc_port: u16 = rest.parse().unwrap();
                            let _ = ports_tx.send((serial.to_string(), pc_port)).await;
                        } else if next_cmd == "reverse:list-forward" {
                            sock.write_all(b"OKAY0000").await.unwrap();
                        } else if next_cmd.starts_with("reverse:killforward:") {
                            sock.write_all(b"OKAYOKAY").await.unwrap();
                        } else {
                            sock.write_all(b"OKAY").await.unwrap();
                        }
                    }
                });
            }
        });

        let transport = Box::new(AdbTransport::new(AdbConfig {
            adb_server_addr: mock_adb_addr.to_string(),
            device_reverse_port: 19527,
            auto_start_server: false,
            adb_binary: "adb".into(),
            reconnect_interval: Duration::from_millis(100),
        }));

        let (inbound_tx, mut inbound_rx) = mpsc::channel(16);
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn({
            let shutdown = shutdown.clone();
            async move {
                let _ = transport.run(inbound_tx, shutdown).await;
            }
        });

        let mut device_ports = HashMap::new();
        for _ in 0..2 {
            let (serial, port) = tokio::time::timeout(Duration::from_secs(2), ports_rx.recv())
                .await
                .unwrap()
                .unwrap();
            device_ports.insert(serial, port);
        }

        assert_eq!(device_ports.len(), 2);
        let port_a = device_ports["DEV-A"];
        let port_b = device_ports["DEV-B"];
        assert_ne!(
            port_a, port_b,
            "each device must get a distinct PC loopback port"
        );

        // Connect one app to DEV-A and one app to DEV-B and confirm exact serial attribution.
        let _s_a = TcpStream::connect(("127.0.0.1", port_a)).await.unwrap();
        let conn_a = tokio::time::timeout(Duration::from_secs(2), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conn_a.meta.serial.as_deref(), Some("DEV-A"));

        let _s_b = TcpStream::connect(("127.0.0.1", port_b)).await.unwrap();
        let conn_b = tokio::time::timeout(Duration::from_secs(2), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conn_b.meta.serial.as_deref(), Some("DEV-B"));

        shutdown.cancel();
        let _ = handle.await;
    }

    #[tokio::test]
    async fn reverse_setup_and_remove_surface_device_side_second_status_failure() {
        let mock = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = mock.local_addr().unwrap();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = mock.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let Some(cmd) = AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                    else {
                        return;
                    };
                    if cmd.starts_with("host:transport:") {
                        sock.write_all(b"OKAY").await.unwrap();
                        let Some(next_cmd) =
                            AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                        else {
                            return;
                        };
                        // 1st status OKAY (host), 2nd status FAIL (device adbd rejected).
                        let reason = if next_cmd.contains("killforward") {
                            "listener not found"
                        } else {
                            "cannot bind listener: address in use"
                        };
                        let resp = format!("OKAYFAIL{:04x}{}", reason.len(), reason);
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let client = AdbClient::new(addr.to_string());
        let err = client
            .setup_reverse("SER-FAIL", 19527, 50001)
            .await
            .expect_err("device-side 2nd FAIL must return error");
        assert!(err.to_string().contains("cannot bind listener"));

        let err2 = client
            .setup_reverse_norebind("SER-FAIL", 19527, 50002)
            .await
            .expect_err("norebind device-side 2nd FAIL must return error");
        assert!(err2.to_string().contains("cannot bind listener"));

        let err3 = client
            .remove_reverse("SER-FAIL", 19527)
            .await
            .expect_err("killforward device-side 2nd FAIL must return error");
        assert!(err3.to_string().contains("listener not found"));
    }

    #[tokio::test]
    async fn adb_transport_respects_live_owner_reclaims_stale_and_cleans_only_own_mapping() {
        let mock = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = mock.local_addr().unwrap();

        // Simulate a stateful ADB server tracking `(serial, remote_spec) -> local_spec`.
        let mappings = std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::<
            (String, String),
            String,
        >::new()));
        let kill_calls = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));

        // Pre-populate a LIVE owner listener on an active local port.
        let live_owner_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_owner_port = live_owner_listener.local_addr().unwrap().port();
        mappings.lock().await.insert(
            ("SER-LIVE".to_string(), "tcp:19527".to_string()),
            format!("tcp:{live_owner_port}"),
        );

        // Pre-populate a STALE dead port (bind then drop immediately so connect fails).
        let stale_port = {
            let tmp = TcpListener::bind("127.0.0.1:0").await.unwrap();
            tmp.local_addr().unwrap().port()
        };
        mappings.lock().await.insert(
            ("SER-STALE".to_string(), "tcp:19527".to_string()),
            format!("tcp:{stale_port}"),
        );

        let mappings_srv = mappings.clone();
        let kill_srv = kill_calls.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = mock.accept().await else {
                    break;
                };
                let mappings_srv = mappings_srv.clone();
                let kill_srv = kill_srv.clone();
                tokio::spawn(async move {
                    let Some(cmd) = AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                    else {
                        return;
                    };
                    if let Some(serial) = cmd.strip_prefix("host:transport:") {
                        sock.write_all(b"OKAY").await.unwrap();
                        let Some(next) = AdbClient::read_length_prefixed(&mut sock).await.unwrap()
                        else {
                            return;
                        };
                        if let Some(rest) = next.strip_prefix("reverse:forward:norebind:") {
                            let (remote, local) = rest.split_once(';').unwrap();
                            let mut map = mappings_srv.lock().await;
                            let key = (serial.to_string(), remote.to_string());
                            if map.contains_key(&key) {
                                let msg = "cannot rebind existing socket";
                                let out = format!("OKAYFAIL{:04x}{}", msg.len(), msg);
                                let _ = sock.write_all(out.as_bytes()).await;
                            } else {
                                map.insert(key, local.to_string());
                                let _ = sock.write_all(b"OKAYOKAY000519527").await;
                            }
                        } else if let Some(rest) = next.strip_prefix("reverse:forward:") {
                            let (remote, local) = rest.split_once(';').unwrap();
                            mappings_srv.lock().await.insert(
                                (serial.to_string(), remote.to_string()),
                                local.to_string(),
                            );
                            let _ = sock.write_all(b"OKAYOKAY000519527").await;
                        } else if next == "reverse:list-forward" {
                            let map = mappings_srv.lock().await;
                            let mut body = String::new();
                            for ((s, r), l) in map.iter() {
                                if s == serial {
                                    body.push_str(&format!("UsbFfs {r} {l}\n"));
                                }
                            }
                            drop(map);
                            // Allow concurrent contenders to observe the same
                            // stale target if the mapping lock is ever removed.
                            if serial == "SER-RACE" {
                                tokio::time::sleep(Duration::from_millis(25)).await;
                            }
                            let out = format!("OKAY{:04x}{}", body.len(), body);
                            let _ = sock.write_all(out.as_bytes()).await;
                        } else if let Some(remote) = next.strip_prefix("reverse:killforward:") {
                            kill_srv.lock().await.push(format!("{serial}:{remote}"));
                            mappings_srv
                                .lock()
                                .await
                                .remove(&(serial.to_string(), remote.to_string()));
                            let _ = sock.write_all(b"OKAYOKAY").await;
                        }
                    }
                });
            }
        });

        let transport = AdbTransport::new(AdbConfig {
            adb_server_addr: addr.to_string(),
            device_reverse_port: 19527,
            auto_start_server: false,
            adb_binary: "adb".into(),
            reconnect_interval: Duration::from_millis(100),
        });
        let client = AdbClient::new(addr.to_string());
        let (inbound_tx, _inbound_rx) = mpsc::channel(8);
        let shutdown = CancellationToken::new();

        // 1. Live owner MUST NOT be overwritten.
        let err = transport
            .provision_device_bridge(&client, "SER-LIVE", inbound_tx.clone(), &shutdown)
            .await
            .err()
            .expect("must refuse to hijack live owner reverse mapping");
        assert!(err.to_string().contains("already owned"));
        assert_eq!(
            mappings
                .lock()
                .await
                .get(&("SER-LIVE".to_string(), "tcp:19527".to_string()))
                .map(String::as_str),
            Some(format!("tcp:{live_owner_port}").as_str()),
            "live owner mapping must remain intact"
        );

        let other_key = ("SER-OTHER".to_string(), "tcp:19527".to_string());
        mappings
            .lock()
            .await
            .insert(other_key.clone(), "localabstract:owned".into());
        assert!(transport
            .provision_device_bridge(&client, "SER-OTHER", inbound_tx.clone(), &shutdown)
            .await
            .is_err());
        assert_eq!(mappings.lock().await[&other_key], "localabstract:owned");

        // Two products can forward from the same device without affecting one
        // another, even when one of the applications shuts down.
        let mut alpha = AdbTransport::new(transport.config.clone());
        let mut beta = AdbTransport::new(transport.config.clone());
        alpha.configure_app("alpha");
        beta.configure_app("beta");
        let mut active = HashMap::new();
        let serial = "SER-SHARED";
        let alpha_link = alpha
            .provision_device_bridge(&client, serial, inbound_tx.clone(), &shutdown)
            .await
            .unwrap();
        let beta_link = beta
            .provision_device_bridge(&client, serial, inbound_tx.clone(), &shutdown)
            .await
            .unwrap();
        let beta_target = format!("tcp:{}", beta_link.local_port);
        active.insert(serial.to_string(), alpha_link);
        alpha.cleanup_all_bridges(&client, &mut active, true).await;
        assert!(!mappings
            .lock()
            .await
            .contains_key(&(serial.into(), "tcp:49337".into())));
        assert_eq!(
            mappings.lock().await[&(serial.into(), "tcp:36621".into())],
            beta_target
        );
        let _still_listening = TcpStream::connect(("127.0.0.1", beta_link.local_port))
            .await
            .unwrap();
        active.insert(serial.to_string(), beta_link);
        beta.cleanup_all_bridges(&client, &mut active, true).await;
        assert_eq!(
            *kill_calls.lock().await,
            vec!["SER-SHARED:tcp:49337", "SER-SHARED:tcp:36621"]
        );
        kill_calls.lock().await.clear();

        // Both ids map to the same device port. Only one of two concurrent
        // attempts to take over a dead mapping may claim the resulting bridge.
        let mut first = AdbTransport::new(transport.config.clone());
        let mut second = AdbTransport::new(transport.config.clone());
        first.configure_app("app.208");
        second.configure_app("app.352");
        let race_key = ("SER-RACE".to_owned(), "tcp:36764".to_owned());
        mappings
            .lock()
            .await
            .insert(race_key.clone(), format!("tcp:{stale_port}"));
        let (a, b) = tokio::join!(
            first.provision_device_bridge(&client, "SER-RACE", inbound_tx.clone(), &shutdown),
            second.provision_device_bridge(&client, "SER-RACE", inbound_tx.clone(), &shutdown),
        );
        let (winner, err) = match (a, b) {
            (Ok(bridge), Err(err)) | (Err(err), Ok(bridge)) => (bridge, err),
            _ => panic!("exactly one Hub should own the mapping"),
        };
        assert!(err.to_string().contains("already owned"));
        assert_eq!(
            mappings.lock().await[&race_key],
            format!("tcp:{}", winner.local_port)
        );
        winner.cancel.cancel();

        // 2. Stale (unlistening) mapping MUST be cleanly reclaimed.
        let bridge = transport
            .provision_device_bridge(&client, "SER-STALE", inbound_tx, &shutdown)
            .await
            .expect("stale reverse mapping should be reclaimed");
        let new_local = format!("tcp:{}", bridge.local_port);
        assert_eq!(
            mappings
                .lock()
                .await
                .get(&("SER-STALE".to_string(), "tcp:19527".to_string()))
                .map(String::as_str),
            Some(new_local.as_str())
        );

        // 3. If another hub replaces SER-STALE before cleanup, cleanup must NOT killforward it.
        mappings.lock().await.insert(
            ("SER-STALE".to_string(), "tcp:19527".to_string()),
            "tcp:61111".to_string(),
        );
        let mut active = HashMap::new();
        active.insert("SER-STALE".to_string(), bridge);
        transport
            .cleanup_all_bridges(&client, &mut active, true)
            .await;
        assert!(
            kill_calls.lock().await.is_empty(),
            "must NOT remove reverse mapping owned by another local_port"
        );
        assert_eq!(
            mappings
                .lock()
                .await
                .get(&("SER-STALE".to_string(), "tcp:19527".to_string()))
                .map(String::as_str),
            Some("tcp:61111")
        );

        // 4. When cleanup STILL owns the mapping, it MUST remove it cleanly.
        let owned_bridge = DeviceBridge {
            wired_id: None,
            local_port: 61111,
            pairing_port: None,
            cancel: CancellationToken::new(),
        };
        let mut active2 = HashMap::new();
        active2.insert("SER-STALE".to_string(), owned_bridge);
        transport
            .cleanup_all_bridges(&client, &mut active2, true)
            .await;
        assert_eq!(*kill_calls.lock().await, vec!["SER-STALE:tcp:19527"]);
        assert!(!mappings
            .lock()
            .await
            .contains_key(&("SER-STALE".to_string(), "tcp:19527".to_string())));

        drop(live_owner_listener);
    }
}
