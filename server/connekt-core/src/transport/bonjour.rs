use crate::error::Result;
use std::process::Stdio;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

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
    pub pairing_hub_id: Option<String>,
    pub pairing_methods: Vec<String>,
}

impl BonjourConfig {
    pub fn new(ws_port: u16, hub_name: impl Into<String>, lan_urls: Vec<String>) -> Self {
        Self {
            ws_port,
            pairing_hub_id: None,
            pairing_methods: Vec::new(),
            hub_name: hub_name.into(),
            lan_urls,
            service_type: CONNEKT_BONJOUR_SERVICE_TYPE.to_string(),
        }
    }

    /// Service type trimmed for OS registration tools (e.g. `"_connekt._tcp"`).
    pub fn reg_type(&self) -> &str {
        self.service_type
            .trim_end_matches('.')
            .trim_end_matches(".local")
    }

    /// TXT record key-value entries published alongside the Bonjour service.
    pub fn txt_records(&self) -> Vec<String> {
        let mut records = vec![
            format!("ws_port={}", self.ws_port),
            "ws_path=/ws".to_string(),
            "proto=ck1".to_string(),
        ];
        if let Some(id) = &self.pairing_hub_id {
            records.push(format!("pairing_hub_id={id}"));
        }
        if !self.pairing_methods.is_empty() {
            records.push(format!("pairing_methods={}", self.pairing_methods.join(",")));
        }
        if !self.lan_urls.is_empty() {
            // Keep TXT entry comfortably under 255-byte single DNS TXT string limit.
            let mut urls = String::new();
            for url in &self.lan_urls {
                let extra = if urls.is_empty() {
                    url.len()
                } else {
                    url.len() + 1
                };
                if urls.len() + extra > 210 {
                    break;
                }
                if !urls.is_empty() {
                    urls.push(',');
                }
                urls.push_str(url);
            }
            if !urls.is_empty() {
                records.push(format!("lan_urls={urls}"));
            }
        }
        records
    }
}

/// Spawns a background Bonjour / mDNS advertiser until `shutdown` is cancelled.
///
/// Uses the host OS's native mDNS daemon (`dns-sd` on macOS, `avahi-publish-service` on Linux)
/// so it integrates cleanly with `mDNSResponder` / `avahi-daemon` without UDP port 5353 conflicts.
pub fn spawn_bonjour_advertiser(config: BonjourConfig, shutdown: CancellationToken) -> Result<()> {
    let _ = spawn_bonjour_advertiser_task(config, shutdown);
    Ok(())
}

/// Spawns the Bonjour / mDNS advertiser task and returns its [`tokio::task::JoinHandle`] so
/// callers (such as `connekt-hub`) can await clean child-process termination on graceful shutdown.
pub fn spawn_bonjour_advertiser_task(
    config: BonjourConfig,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    spawn_bonjour_for_app(config, shutdown, "")
}

/// Advertise the product in TXT metadata, keeping the service type unchanged.
pub fn spawn_bonjour_for_app(
    config: BonjourConfig,
    shutdown: CancellationToken,
    app_id: &str,
) -> tokio::task::JoinHandle<()> {
    if config.pairing_hub_id.is_some() {
        let app_id = app_id.trim().to_owned();
        return tokio::spawn(advertise_paired(config, shutdown, app_id, None));
    }
    spawn_native(config, shutdown, app_id)
}

pub(crate) fn spawn_bonjour_for_pairing(
    config: BonjourConfig,
    shutdown: CancellationToken,
    app_id: &str,
    pairing: Arc<crate::pairing::Pairing>,
) -> tokio::task::JoinHandle<()> {
    let app_id = app_id.trim().to_owned();
    tokio::spawn(advertise_paired(config, shutdown, app_id, Some(pairing)))
}

// iOS reads the current secure addresses and active pairing methods in TXT. Replace
// the registration when the host changes networks or pairing availability changes.
async fn advertise_paired(
    mut config: BonjourConfig,
    shutdown: CancellationToken,
    app_id: String,
    pairing: Option<Arc<crate::pairing::Pairing>>,
) {
    use std::time::Duration;
    if app_id.len() + "app_id=".len() > 255 || app_id.contains('\0') {
        warn!("app_id cannot be represented as a Bonjour TXT entry");
        return;
    }
    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], config.ws_port));
    let notify = pairing.as_ref().map(|p| p.discovery_notify());
    while !shutdown.is_cancelled() {
        config.lan_urls = crate::pairing::secure_urls(addr);
        if let Some(p) = &pairing {
            config.pairing_methods = p.active_wireless_methods();
        }
        let stop = shutdown.child_token();
        let mut registration = {
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            {
                tokio::spawn(advertise_embedded(
                    config.clone(),
                    stop.clone(),
                    app_id.clone(),
                ))
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            {
                spawn_native(config.clone(), stop.clone(), &app_id)
            }
        };
        let changes = async {
            loop {
                let wait_notify = async {
                    match &notify {
                        Some(n) => n.notified().await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    _ = wait_notify => {}
                }
                let urls_changed = config.lan_urls != crate::pairing::secure_urls(addr);
                let methods_changed = pairing
                    .as_ref()
                    .is_some_and(|p| config.pairing_methods != p.active_wireless_methods());
                if urls_changed || methods_changed {
                    return;
                }
            }
        };
        tokio::select! {
            _=shutdown.cancelled()=> {},
            _=changes=> {},
            _=&mut registration=>{
                tokio::select! {_=shutdown.cancelled()=>return,_=tokio::time::sleep(Duration::from_secs(5))=>{}}
                continue;
            },
        }
        stop.cancel();
        let _ = registration.await;
    }
}

#[cfg(any(test, target_os = "linux", target_os = "windows"))]
fn embedded_service(config: &BonjourConfig, app_id: &str) -> Option<mdns_sd::ServiceInfo> {
    use std::collections::HashMap;
    use std::net::{IpAddr, SocketAddr};
    let id = config.pairing_hub_id.as_deref()?;
    let prefix: String = id.chars().take(16).collect();
    let ips: Vec<IpAddr> = config
        .lan_urls
        .iter()
        .filter_map(|url| {
            let addr: SocketAddr = url
                .strip_prefix("wss://")?
                .strip_suffix("/ws")?
                .parse()
                .ok()?;
            (addr.port() == config.ws_port
                && !addr.ip().is_loopback()
                && !addr.ip().is_unspecified())
            .then_some(addr.ip())
        })
        .collect();
    if ips.is_empty() {
        return None;
    }
    let mut properties: HashMap<_, _> = config
        .txt_records()
        .iter()
        .filter_map(|txt| {
            let (key, value) = txt.split_once('=')?;
            Some((key.to_owned(), value.to_owned()))
        })
        .collect();
    if !app_id.is_empty() {
        properties.insert("app_id".into(), app_id.into());
    }
    let mut service = mdns_sd::ServiceInfo::new(
        &config.service_type,
        &format!("Connekt {prefix}"),
        &format!("connekt-{prefix}.local."),
        ips.as_slice(),
        config.ws_port,
        properties,
    )
    .ok()?;
    service.set_interfaces(
        ips.into_iter()
            .map(mdns_sd::IfKind::Addr)
            .collect::<Vec<_>>(),
    );
    Some(service)
}

#[cfg(any(test, target_os = "linux", target_os = "windows"))]
async fn advertise_embedded(config: BonjourConfig, stop: CancellationToken, app_id: String) {
    let Some(service) = embedded_service(&config, &app_id) else {
        stop.cancelled().await;
        return;
    };
    let daemon = match mdns_sd::ServiceDaemon::new() {
        Ok(daemon) => daemon,
        Err(error) => {
            warn!(%error,"cannot start local DNS-SD");
            return;
        }
    };
    let name = service.get_fullname().to_owned();
    if let Err(error) = daemon.register(service) {
        warn!(%error,"cannot advertise paired Hub with DNS-SD");
        let _ = daemon.shutdown();
        return;
    }
    stop.cancelled().await;
    let _ = tokio::task::spawn_blocking(move || {
        use std::time::Duration;
        if let Ok(done) = daemon.unregister(&name) {
            let _ = done.recv_timeout(Duration::from_millis(350));
        }
        if let Ok(done) = daemon.shutdown() {
            let _ = done.recv_timeout(Duration::from_millis(500));
        }
    })
    .await;
}

fn spawn_native(
    config: BonjourConfig,
    shutdown: CancellationToken,
    app_id: &str,
) -> tokio::task::JoinHandle<()> {
    let app_id = app_id.trim().to_owned();
    tokio::spawn(async move {
        let reg_type = config.reg_type().to_string();
        let port_str = config.ws_port.to_string();
        let mut txt_records = config.txt_records();
        let mut service_name = sanitize_service_name(&config.hub_name);
        if !app_id.is_empty() {
            // DNS-SD limits each individual TXT string to 255 bytes. Never
            // truncate a product id or silently publish an unscoped service.
            let txt = format!("app_id={app_id}");
            if txt.len() > 255 || txt.contains('\0') {
                warn!("app_id cannot be represented as a Bonjour TXT entry");
                return;
            }
            txt_records.push(txt);
            service_name = format!("{} {service_name}", config.ws_port);
        }

        let mut cmd = build_os_register_command(&service_name, &reg_type, &port_str, &txt_records);
        let Some(mut cmd) = cmd.take() else {
            debug!("bonjour advertising is not configured for this OS");
            shutdown.cancelled().await;
            return;
        };

        if shutdown.is_cancelled() {
            return;
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        match cmd.spawn() {
            Ok(mut child) => {
                info!(
                    service_name = %service_name,
                    service_type = %reg_type,
                    ws_port = config.ws_port,
                    "Bonjour mDNS service registered"
                );
                tokio::select! {
                    _ = shutdown.cancelled() => {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                    }
                    status = child.wait() => {
                        debug!(status = ?status, "Bonjour advertiser process exited");
                    }
                }
            }
            Err(err) => {
                warn!(
                    error = %err,
                    service_type = %reg_type,
                    "Bonjour advertiser unavailable (continuing without mDNS)"
                );
                shutdown.cancelled().await;
            }
        }
    })
}

fn sanitize_service_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "Connekt Hub".to_string()
    } else {
        cleaned
    }
}

fn build_os_register_command(
    service_name: &str,
    reg_type: &str,
    port_str: &str,
    txt_records: &[String],
) -> Option<tokio::process::Command> {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = tokio::process::Command::new("/usr/bin/dns-sd");
        cmd.arg("-R")
            .arg(service_name)
            .arg(reg_type)
            .arg("local")
            .arg(port_str);
        for rec in txt_records {
            cmd.arg(rec);
        }
        Some(cmd)
    }

    #[cfg(target_os = "linux")]
    {
        let mut cmd = tokio::process::Command::new("avahi-publish-service");
        cmd.arg(service_name).arg(reg_type).arg(port_str);
        for rec in txt_records {
            cmd.arg(rec);
        }
        Some(cmd)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (service_name, reg_type, port_str, txt_records);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn embedded_pairing_advertisement_includes_only_paired_local_addresses_and_stops() {
        let port = 34123;
        let mut config =
            BonjourConfig::new(port, "test", vec![format!("wss://192.168.9.3:{port}/ws")]);
        config.pairing_hub_id = Some("abcd1234".repeat(8));
        let info = embedded_service(&config, "product").unwrap();
        assert_eq!(info.get_property_val_str("app_id"), Some("product"));
        assert_eq!(
            info.get_property_val_str("pairing_hub_id"),
            config.pairing_hub_id.as_deref()
        );
        assert_eq!(
            info.get_property_val_str("lan_urls"),
            Some(config.lan_urls[0].as_str())
        );
        assert_eq!(info.get_addresses_v4().len(), 1);
        let stop = CancellationToken::new();
        let task = tokio::spawn(advertise_embedded(config, stop.clone(), "product".into()));
        tokio::task::yield_now().await;
        stop.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn bonjour_config_formats_reg_type_and_txt_records() {
        let cfg = BonjourConfig::new(
            9527,
            "My MacBook",
            vec!["ws://192.168.1.10:9527/ws".to_string()],
        );
        assert_eq!(cfg.reg_type(), "_connekt._tcp");
        let txt = cfg.txt_records();
        assert!(txt.contains(&"ws_port=9527".to_string()));
        assert!(txt.contains(&"ws_path=/ws".to_string()));
        assert!(txt.contains(&"lan_urls=ws://192.168.1.10:9527/ws".to_string()));
    }
}
