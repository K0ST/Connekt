//! Android Open Accessory. Enumerating candidates is read-only. Only an explicit
//! selection may switch a phone out of its current USB configuration.
use crate::protocol::{Frame, FrameType, TransportKind, DEFAULT_MAX_PAYLOAD_LEN};
use crate::transport::{
    AdbClient, ConnectionMeta, FrameReader, FrameWriter, InboundConnection, StreamFrameReader,
};
use crate::{ConnektError, Result};
use async_trait::async_trait;
use nusb::descriptors::TransferType;
use nusb::transfer::{Bulk, ControlIn, ControlOut, ControlType, In, Out, Recipient, TransferError};
use nusb::{Device, DeviceInfo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io,
    time::Duration,
};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Copy, Clone, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AndroidUsbMode {
    #[default]
    Auto,
    Adb,
    Aoa,
}

#[derive(Debug, Clone, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsbAccessoryIdentity {
    pub manufacturer: String,
    pub model: String,
    pub description: String,
}

impl Default for UsbAccessoryIdentity {
    fn default() -> Self {
        Self {
            manufacturer: "Connekt".into(),
            model: "Connekt Hub".into(),
            description: "Connect to Connekt Hub".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AndroidUsbConfig {
    pub mode: AndroidUsbMode,
    pub accessory: UsbAccessoryIdentity,
}

impl AndroidUsbConfig {
    pub fn validate(&self) -> Result<()> {
        for s in [
            &self.accessory.manufacturer,
            &self.accessory.model,
            &self.accessory.description,
        ] {
            if s.trim().is_empty() || s.len() > 255 || s.contains('\0') {
                return Err(ConnektError::InvalidArgument(
                    "AOA accessory strings must be 1-255 UTF-8 bytes without NUL".into(),
                ));
            }
        }
        Ok(())
    }
}

/// An attached candidate. Use the current id when the user selects this device.
/// A candidate in normal mode must still answer Android's accessory protocol probe.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidUsbDevice {
    pub id: String,
    pub name: String,
    pub port: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub accessory: bool,
    pub adb_interface: bool,
}

fn port(device: &DeviceInfo) -> String {
    format!(
        "{}-{}",
        device.bus_id(),
        device
            .port_chain()
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(".")
    )
}

fn accessory_id(vid: u16, pid: u16) -> bool {
    vid == 0x18d1 && matches!(pid, 0x2d00 | 0x2d01)
}

fn candidate(d: &DeviceInfo) -> Option<AndroidUsbDevice> {
    if d.class() == 9 || d.vendor_id() == 0x05ac || d.port_chain().is_empty() {
        return None;
    }
    let accessory = accessory_id(d.vendor_id(), d.product_id());
    let adb_interface = d
        .interfaces()
        .any(|i| (i.class(), i.subclass(), i.protocol()) == (0xff, 0x42, 1));
    let imaging = d.interfaces().any(|i| i.class() == 6) || d.class() == 6;
    // Some single-function phones expose only a vendor interface (or no
    // interface summary on Windows). Never send a vendor request while listing.
    if !(accessory
        || adb_interface
        || imaging
        || matches!(
            d.vendor_id(),
            0x18d1 | 0x2717 | 0x12d1 | 0x04e8 | 0x22b8 | 0x2a70 | 0x22d9 | 0x2d95
        ))
    {
        return None;
    }
    let port = port(d);
    let id = format!(
        "{:x}",
        Sha256::digest(format!(
            "{}:{:?}:{:04x}:{:04x}",
            port,
            d.id(),
            d.vendor_id(),
            d.product_id()
        ))
    );
    Some(AndroidUsbDevice {
        id,
        name: d.product_string().unwrap_or("USB device").to_owned(),
        port,
        vendor_id: d.vendor_id(),
        product_id: d.product_id(),
        accessory,
        adb_interface,
    })
}

pub(crate) async fn devices() -> Result<Vec<AndroidUsbDevice>> {
    Ok(nusb::list_devices()
        .await
        .map_err(io::Error::from)?
        .filter_map(|d| candidate(&d))
        .collect())
}

fn reserve(port: &str) -> Result<File> {
    let name = format!("connekt-aoa-{:x}.lock", Sha256::digest(port));
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(std::env::temp_dir().join(name))?;
    file.try_lock().map_err(|err| match err {
        std::fs::TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::WouldBlock,
            "Another Hub is using this USB port",
        ),
        std::fs::TryLockError::Error(err) => err,
    })?;
    Ok(file)
}

const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);

// Windows submits device-recipient control transfers through a WinUSB interface.
// Linux and macOS can send these requests without claiming the phone's MTP interface.
async fn start_accessory(d: &Device, info: &DeviceInfo, cfg: &AndroidUsbConfig) -> Result<()> {
    #[cfg(target_os = "windows")]
    let control = d
        .claim_interface(
            info.interfaces()
                .find(|i| (i.class(), i.subclass(), i.protocol()) == (255, 66, 1))
                .map(|i| i.interface_number())
                .unwrap_or(0),
        )
        .await
        .map_err(io::Error::from)?;
    #[cfg(not(target_os = "windows"))]
    let control = {
        let _ = info;
        d
    };
    let version = control
        .control_in(
            ControlIn {
                control_type: ControlType::Vendor,
                recipient: Recipient::Device,
                request: 51,
                value: 0,
                index: 0,
                length: 2,
            },
            CONTROL_TIMEOUT,
        )
        .await
        .map_err(io::Error::from)?;
    if version.len() != 2 || u16::from_le_bytes([version[0], version[1]]) == 0 {
        return Err(ConnektError::InvalidArgument(
            "Device does not support Android Open Accessory".into(),
        ));
    }
    for (index, s) in [
        (0, cfg.accessory.manufacturer.as_str()),
        (1, &cfg.accessory.model),
        (2, &cfg.accessory.description),
        (3, "1.0"),
    ] {
        let mut bytes = s.as_bytes().to_vec();
        bytes.push(0);
        control
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request: 52,
                    value: 0,
                    index,
                    data: &bytes,
                },
                CONTROL_TIMEOUT,
            )
            .await
            .map_err(io::Error::from)?;
    }
    match control
        .control_out(
            ControlOut {
                control_type: ControlType::Vendor,
                recipient: Recipient::Device,
                request: 53,
                value: 0,
                index: 0,
                data: &[],
            },
            CONTROL_TIMEOUT,
        )
        .await
    {
        Ok(()) | Err(TransferError::Disconnected) => Ok(()),
        Err(e) => Err(io::Error::from(e).into()),
    }
}

struct AccessoryWriter(nusb::io::EndpointWrite<Bulk>);

#[async_trait]
impl FrameWriter for AccessoryWriter {
    async fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        self.0.write_all(&frame.encode()?).await?;
        // Complete short, packet-aligned writes even if Android requested 16 KiB.
        self.0.flush_end_async().await?;
        Ok(())
    }
    async fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

struct AccessoryReader {
    hello: Option<Frame>,
    stream: Box<dyn FrameReader>,
}

#[async_trait]
impl FrameReader for AccessoryReader {
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        if let Some(hello) = self.hello.take() {
            return Ok(Some(hello));
        }
        let next = self.stream.read_frame().await?;
        if next
            .as_ref()
            .is_some_and(|frame| frame.frame_type == FrameType::Hello)
        {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Android reopened its USB accessory",
            )
            .into());
        }
        Ok(next)
    }
}

// When the desktop process exits, Android may still have the old file descriptor open.
// A fresh echo distinguishes this connection's HELLO from bytes left in a USB queue.
async fn confirm_open(
    reader: &mut dyn FrameReader,
    writer: &mut dyn FrameWriter,
    attempt: &str,
    app_id: &str,
) -> Result<Frame> {
    let probe = Frame::with_json_header(
        FrameType::Ping,
        &serde_json::json!({"aoa_open": attempt}),
        bytes::Bytes::new(),
    )?;
    let (_, mut incoming) = tokio::try_join!(writer.write_frame(&probe), reader.read_frame())?;
    while let Some(frame) = incoming {
        if frame.frame_type == FrameType::Hello {
            let fields: serde_json::Value = frame.parse_header()?;
            if fields["aoa_open"].as_str() == Some(attempt) {
                if fields["app_id"].as_str().unwrap_or("").trim() != app_id {
                    return Err(ConnektError::InvalidArgument(
                        "The Android app uses a different Connekt appId".into(),
                    ));
                }
                return Ok(frame);
            }
            // An app that was still connected to the previous Hub reopened its descriptor.
            writer.write_frame(&probe).await?;
        }
        incoming = reader.read_frame().await?;
    }
    Err(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "USB accessory disconnected before HELLO",
    )
    .into())
}

struct SelectedAccessory {
    serial: Option<String>,
    device: Device,
    port: String,
    _reservation: File,
    hub_id: String,
    app_id: String,
    shutdown: CancellationToken,
}

impl SelectedAccessory {
    async fn open(&self) -> Result<(InboundConnection, CancellationToken)> {
        let device = &self.device;
        let (interface_number, ep_in, ep_out) = device
            .active_configuration()
            .map_err(io::Error::from)?
            .interface_alt_settings()
            .find_map(|i| {
                // Android's ADB interface is ff/42/01. Never claim it.
                if (i.class(), i.subclass(), i.protocol(), i.alternate_setting())
                    != (255, 255, 0, 0)
                {
                    return None;
                }
                let bulk = || {
                    i.endpoints()
                        .filter(|e| e.transfer_type() == TransferType::Bulk)
                        .map(|e| e.address())
                };
                Some((
                    i.interface_number(),
                    bulk().find(|ep| ep & 0x80 != 0)?,
                    bulk().find(|ep| ep & 0x80 == 0)?,
                ))
            })
            .ok_or_else(|| io::Error::other("Android accessory bulk interface is missing"))?;
        let interface = device.claim_interface(interface_number).await
        .map_err(|e| { let err = io::Error::from(e); io::Error::new(err.kind(), format!("Cannot claim the USB accessory. Check host permissions, drivers and other apps: {err}")) })?;
        let reader = interface
            .endpoint::<Bulk, In>(ep_in)
            .map_err(io::Error::from)?
            .reader(16 * 1024)
            .with_num_transfers(2);
        let writer = interface
            .endpoint::<Bulk, Out>(ep_out)
            .map_err(io::Error::from)?
            .writer(16 * 1024);
        let released = CancellationToken::new();
        let mut reader = StreamFrameReader::new(
            reader,
            DEFAULT_MAX_PAYLOAD_LEN,
            Some(Box::new(released.clone().drop_guard())),
        );
        let mut writer = AccessoryWriter(writer);
        static NEXT_OPEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let attempt = format!(
            "{}-{:x}",
            self.hub_id,
            NEXT_OPEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let hello = tokio::time::timeout(Duration::from_secs(120), confirm_open(&mut reader, &mut writer, &attempt, &self.app_id))
        .await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "No Android app confirmed this connection. Open the app and allow the USB accessory, then try again."))??;
        Ok((
            InboundConnection {
                meta: ConnectionMeta {
                    adb_pairing: false,
                    transport: TransportKind::Aoa,
                    wired_usb: true,
                    remote_addr: Some(self.port.clone()),
                    serial: self.serial.clone(),
                },
                reader: Box::new(AccessoryReader {
                    hello: Some(hello),
                    stream: Box::new(reader),
                }),
                writer: Box::new(writer),
                disconnect: self.shutdown.child_token(),
            },
            released,
        ))
    }

    // Reopen only this USB handle. A different attachment needs a fresh user selection.
    async fn follow(
        self,
        mut released: CancellationToken,
        inbound: tokio::sync::mpsc::Sender<InboundConnection>,
    ) {
        loop {
            tokio::select! {
                _ = self.shutdown.cancelled() => return,
                _ = released.cancelled() => {}
            }
            let reopen = async {
                // Give the previous writer time to release its endpoint.
                tokio::time::sleep(Duration::from_millis(200)).await;
                let (conn, next) = self.open().await?;
                inbound.send(conn).await.map_err(|_| ConnektError::Closed)?;
                Ok::<_, ConnektError>(next)
            };
            tokio::select! {
                _ = self.shutdown.cancelled() => return,
                result = reopen => match result {
                    Ok(next) => released = next,
                    Err(err) => { tracing::debug!(%err, "Selected USB accessory was released"); return; }
                }
            }
        }
    }
}

pub(crate) async fn connect(
    cfg: &AndroidUsbConfig,
    id: &str,
    adb_server: Option<&str>,
    hub_id: &str,
    app_id: &str,
    inbound: tokio::sync::mpsc::Sender<InboundConnection>,
    shutdown: CancellationToken,
) -> Result<AndroidUsbMode> {
    let mut selected = nusb::list_devices()
        .await
        .map_err(io::Error::from)?
        .find_map(|d| candidate(&d).filter(|c| c.id == id).map(|c| (d, c)))
        .ok_or_else(|| {
            ConnektError::InvalidArgument(
                "USB selection has expired. List devices and select the phone again.".into(),
            )
        })?;
    let c = selected.1;
    let info = &mut selected.0;
    if let Some(server) = adb_server.filter(|_| cfg.mode == AndroidUsbMode::Auto && c.adb_interface)
    {
        let lookup = async {
            let mut stream = AdbClient::new(server).open_track_devices().await.ok()?;
            let local = stream.peer_addr().ok()?.ip().is_loopback();
            let list = AdbClient::read_length_prefixed(&mut stream).await.ok()??;
            let serial = info.serial_number()?;
            AdbClient::parse_track_devices(&list)
                .into_iter()
                .find(|d| d.serial == serial && d.wired_id(local).is_some())
        };
        if tokio::time::timeout(Duration::from_secs(1), lookup)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return Ok(AndroidUsbMode::Adb);
        }
    }
    // An existing wired ADB path does not claim the accessory interface.
    let reservation = reserve(&c.port)?;
    let serial = info.serial_number().filter(|s| !s.is_empty()).map(str::to_owned);
    if !c.accessory {
        let device = info.open().await.map_err(io::Error::from)?;
        start_accessory(&device, info, cfg).await?;
        drop(device);
        *info = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                for d in nusb::list_devices().await.map_err(io::Error::from)? {
                    if port(&d) == c.port && accessory_id(d.vendor_id(), d.product_id()) {
                        return Ok::<_, io::Error>(d);
                    }
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        })
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "Phone did not return in USB accessory mode",
            )
        })??;
    }
    let device = info.open().await.map_err(io::Error::from)?;
    let selected = SelectedAccessory {
        serial,
        device,
        port: c.port,
        _reservation: reservation,
        hub_id: hub_id.to_owned(),
        app_id: app_id.to_owned(),
        shutdown,
    };
    let (conn, released) = selected.open().await?;
    inbound.send(conn).await.map_err(|_| ConnektError::Closed)?;
    tokio::spawn(selected.follow(released, inbound));
    Ok(AndroidUsbMode::Aoa)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_selected_apps_fresh_hello_is_handed_to_the_hub() {
        use crate::protocol::{read_frame, write_frame};
        use crate::transport::StreamFrameWriter;
        for (app_id, permitted) in [("product", true), ("other", false)] {
            let (host, mut phone) = tokio::io::duplex(4096);
            let (read, write) = tokio::io::split(host);
            let mut reader = StreamFrameReader::new(read, DEFAULT_MAX_PAYLOAD_LEN, None);
            let mut writer = StreamFrameWriter::new(write);
            let host = confirm_open(&mut reader, &mut writer, "new-open", "product");
            let mobile = async {
                let probe = read_frame(&mut phone, 1024).await.unwrap().unwrap();
                assert_eq!(probe.frame_type, FrameType::Ping);
                write_frame(&mut phone, &Frame::new(FrameType::Pong))
                    .await
                    .unwrap();
                for key in ["previous-open", "new-open"] {
                    let hello = Frame::with_json_header(
                        FrameType::Hello,
                        &serde_json::json!({"aoa_open":key, "app_id":app_id}),
                        bytes::Bytes::new(),
                    )
                    .unwrap();
                    write_frame(&mut phone, &hello).await.unwrap();
                }
                // Keep the peer alive while the host consumes the two frames.
                let retry = read_frame(&mut phone, 1024).await.unwrap().unwrap();
                assert_eq!(retry.frame_type, FrameType::Ping);
            };
            let (result, ()) = tokio::join!(host, mobile);
            assert_eq!(result.is_ok(), permitted);
            if let Ok(hello) = result {
                assert_eq!(
                    hello.parse_header::<serde_json::Value>().unwrap()["aoa_open"],
                    "new-open"
                );
            }
        }
    }

    #[test]
    fn accessory_ids_exclude_unrelated_google_and_usb_devices() {
        assert!(accessory_id(0x18d1, 0x2d00));
        assert!(accessory_id(0x18d1, 0x2d01));
        assert!(!accessory_id(0x18d1, 0x4ee7));
        assert!(!accessory_id(0x05ac, 0x2d00));
    }

    #[test]
    fn validate_strings_before_sending_usb_requests() {
        for (value, valid) in [
            ("x".repeat(255), true),
            ("\u{754c}".repeat(86), false),
            ("  ".into(), false),
            ("a\0b".into(), false),
        ] {
            let cfg = AndroidUsbConfig {
                accessory: UsbAccessoryIdentity {
                    model: value,
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(cfg.validate().is_ok(), valid);
        }
    }

    #[test]
    fn only_one_hub_can_use_the_selected_port_until_it_is_released() {
        let port = format!("test-port-{}", std::process::id());
        let first = reserve(&port).unwrap();
        assert!(
            matches!(reserve(&port), Err(ConnektError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock)
        );
        let other = reserve(&format!("{port}-other")).unwrap();
        drop(first);
        assert!(reserve(&port).is_ok());
        drop(other);
    }
}
