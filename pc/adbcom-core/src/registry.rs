use crate::protocol::{Frame, HelloHeader, PeerInfo, TransportKind};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Active outbound channel handle for one physical transport link of a peer.
#[derive(Clone)]
pub struct LinkHandle {
    pub link_id: u64,
    pub transport: TransportKind,
    pub tx: mpsc::Sender<Frame>,
    pub cancel: CancellationToken,
}

struct PeerEntry {
    info: PeerInfo,
    links: HashMap<TransportKind, LinkHandle>,
}

/// Outcome of registering a newly authenticated transport link in [`PeerRegistry`].
pub enum RegisterOutcome {
    /// First active link for this `peer_id`.
    Online(PeerInfo),
    /// Peer was already online; link list or active transport changed (or same-transport link replaced).
    Updated {
        info: PeerInfo,
        replaced_link_cancel: Option<CancellationToken>,
    },
}

/// Outcome of removing a closed transport link from [`PeerRegistry`].
pub enum UnregisterOutcome {
    /// Link was already superseded by a newer `link_id`; no state changed.
    Noop,
    /// Peer still has at least one remaining link (failover occurred).
    Updated(PeerInfo),
    /// Last active link closed; peer is now offline.
    Offline { peer_id: String },
}

/// Thread-safe (when wrapped in a lock) registry managing online peers, multi-link deduplication,
/// transport priority selection (`adb > lan > relay`), and USB serial affinity.
#[derive(Default)]
pub struct PeerRegistry {
    peers: HashMap<String, PeerEntry>,
    /// Remembers last known ADB USB serial per `peer_id` so UI device grouping stays stable
    /// even if the USB cable is unplugged and traffic seamlessly fails over to LAN.
    serial_cache: HashMap<String, String>,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an authenticated transport link for `hello.peer_id`.
    pub fn register_link(
        &mut self,
        hello: HelloHeader,
        transport_override: TransportKind,
        serial: Option<String>,
        link_id: u64,
        tx: mpsc::Sender<Frame>,
        cancel: CancellationToken,
    ) -> RegisterOutcome {
        let peer_id = hello.peer_id.clone();

        let effective_serial = match serial {
            Some(s) => {
                self.serial_cache.insert(peer_id.clone(), s.clone());
                Some(s)
            }
            None => self.serial_cache.get(&peer_id).cloned(),
        };

        let handle = LinkHandle {
            link_id,
            transport: transport_override.clone(),
            tx,
            cancel,
        };

        if let Some(entry) = self.peers.get_mut(&peer_id) {
            entry.info.device_id = hello.device_id;
            if effective_serial.is_some() {
                entry.info.serial = effective_serial;
            }
            entry.info.package_name = hello.package_name;
            if !hello.app_name.is_empty() {
                entry.info.app_name = hello.app_name;
            }
            if !hello.process_name.is_empty() {
                entry.info.process_name = hello.process_name;
            }
            entry.info.pid = hello.pid;
            entry.info.platform = hello.platform;
            if !hello.model.is_empty() {
                entry.info.model = hello.model;
            }
            if !hello.manufacturer.is_empty() {
                entry.info.manufacturer = hello.manufacturer;
            }
            if !hello.os_version.is_empty() {
                entry.info.os_version = hello.os_version;
            }
            if !hello.sdk_version.is_empty() {
                entry.info.sdk_version = hello.sdk_version;
            }

            let replaced_link_cancel = entry
                .links
                .insert(transport_override, handle)
                .map(|old| old.cancel);

            recompute_transports(&mut entry.info, &entry.links);
            RegisterOutcome::Updated {
                info: entry.info.clone(),
                replaced_link_cancel,
            }
        } else {
            let mut links = HashMap::new();
            links.insert(transport_override.clone(), handle);

            let info = PeerInfo {
                peer_id: peer_id.clone(),
                device_id: hello.device_id,
                serial: effective_serial,
                package_name: hello.package_name,
                app_name: hello.app_name,
                process_name: hello.process_name,
                pid: hello.pid,
                platform: hello.platform,
                model: hello.model,
                manufacturer: hello.manufacturer,
                os_version: hello.os_version,
                sdk_version: hello.sdk_version,
                transports: vec![transport_override.clone()],
                active_transport: transport_override,
                connected_at_ms: now_ms(),
            };

            self.peers.insert(
                peer_id,
                PeerEntry {
                    info: info.clone(),
                    links,
                },
            );
            RegisterOutcome::Online(info)
        }
    }

    /// Unregisters a specific `(peer_id, transport, link_id)` if it is still the active entry.
    pub fn unregister_link(
        &mut self,
        peer_id: &str,
        transport: &TransportKind,
        link_id: u64,
    ) -> UnregisterOutcome {
        let Some(entry) = self.peers.get_mut(peer_id) else {
            return UnregisterOutcome::Noop;
        };

        let matches = entry
            .links
            .get(transport)
            .map(|h| h.link_id == link_id)
            .unwrap_or(false);
        if !matches {
            return UnregisterOutcome::Noop;
        }

        entry.links.remove(transport);
        if entry.links.is_empty() {
            self.peers.remove(peer_id);
            UnregisterOutcome::Offline {
                peer_id: peer_id.to_string(),
            }
        } else {
            recompute_transports(&mut entry.info, &entry.links);
            UnregisterOutcome::Updated(entry.info.clone())
        }
    }

    /// Returns the outbound sender for the highest-priority active transport of `peer_id`.
    pub fn active_sender(&self, peer_id: &str) -> Option<mpsc::Sender<Frame>> {
        self.active_sender_with_transport(peer_id).map(|(_, tx)| tx)
    }

    /// Returns both the active transport kind and outbound sender for `peer_id`.
    pub fn active_sender_with_transport(
        &self,
        peer_id: &str,
    ) -> Option<(TransportKind, mpsc::Sender<Frame>)> {
        let entry = self.peers.get(peer_id)?;
        entry
            .links
            .get(&entry.info.active_transport)
            .map(|h| (h.transport.clone(), h.tx.clone()))
    }

    /// Returns outbound senders for all online peers, optionally excluding one `peer_id`.
    pub fn all_active_senders(&self, exclude: Option<&str>) -> Vec<(String, mpsc::Sender<Frame>)> {
        self.peers
            .iter()
            .filter(|(id, _)| exclude.map(|ex| ex != id.as_str()).unwrap_or(true))
            .filter_map(|(id, entry)| {
                entry
                    .links
                    .get(&entry.info.active_transport)
                    .map(|h| (id.clone(), h.tx.clone()))
            })
            .collect()
    }

    /// Collects deduplicated active `(peer_id, transport, sender)` handles for a subset of peers
    /// in a single registry read. Uses a zero-HashSet linear scan for small lists (<= 8).
    pub fn senders_for_peers<'a, I>(
        &self,
        targets: I,
        exclude: Option<&str>,
    ) -> Vec<(String, TransportKind, mpsc::Sender<Frame>)>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let iter = targets.into_iter();
        let (lower, _) = iter.size_hint();
        let mut out: Vec<(String, TransportKind, mpsc::Sender<Frame>)> =
            Vec::with_capacity(lower.min(32));
        let mut seen_large: Option<std::collections::HashSet<String>> = None;

        for raw in iter {
            let id = raw.trim();
            if id.is_empty() || exclude.map(|ex| ex == id).unwrap_or(false) {
                continue;
            }
            if let Some(ref mut set) = seen_large {
                if !set.insert(id.to_string()) {
                    continue;
                }
            } else {
                if out.iter().any(|(existing, _, _)| existing == id) {
                    continue;
                }
                if out.len() >= 8 {
                    let mut set = std::collections::HashSet::with_capacity(out.len() * 2);
                    for (existing, _, _) in &out {
                        set.insert(existing.clone());
                    }
                    set.insert(id.to_string());
                    seen_large = Some(set);
                }
            }

            if let Some(entry) = self.peers.get(id) {
                if let Some(h) = entry.links.get(&entry.info.active_transport) {
                    out.push((id.to_string(), h.transport.clone(), h.tx.clone()));
                }
            }
        }
        out
    }

    /// Returns a deterministic snapshot of all online peers sorted by `peer_id`.
    pub fn list_peers(&self) -> Vec<PeerInfo> {
        let mut list: Vec<PeerInfo> = self.peers.values().map(|e| e.info.clone()).collect();
        list.sort_by(|a, b| a.peer_id.cmp(&b.peer_id));
        list
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }
}

fn recompute_transports(info: &mut PeerInfo, links: &HashMap<TransportKind, LinkHandle>) {
    let mut kinds: Vec<TransportKind> = links.keys().cloned().collect();
    kinds.sort_by(|a, b| {
        b.priority()
            .cmp(&a.priority())
            .then_with(|| a.as_str().cmp(b.as_str()))
    });
    if let Some(best) = kinds.first().cloned() {
        info.active_transport = best;
    }
    info.transports = kinds;
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hello(peer_id: &str, transport: TransportKind) -> HelloHeader {
        HelloHeader {
            peer_id: peer_id.into(),
            device_id: "dev-1".into(),
            package_name: "com.demo.shop".into(),
            app_name: "Shop".into(),
            process_name: "com.demo.shop".into(),
            pid: 1001,
            platform: "android".into(),
            model: "Pixel 8".into(),
            manufacturer: "Google".into(),
            os_version: "14".into(),
            transport,
            sdk_version: "0.1.0".into(),
        }
    }

    #[test]
    fn merges_adb_and_lan_and_fails_over_on_unplug() {
        let mut reg = PeerRegistry::new();
        let (lan_tx, _lan_rx) = mpsc::channel(8);
        let (adb_tx, _adb_rx) = mpsc::channel(8);

        // 1. Peer connects via LAN first.
        match reg.register_link(
            sample_hello("p1/shop", TransportKind::Lan),
            TransportKind::Lan,
            None,
            1,
            lan_tx,
            CancellationToken::new(),
        ) {
            RegisterOutcome::Online(info) => {
                assert_eq!(info.active_transport, TransportKind::Lan);
                assert_eq!(info.transports, vec![TransportKind::Lan]);
                assert_eq!(info.serial, None);
            }
            _ => panic!("expected Online"),
        }

        // 2. Same peer connects via ADB -> merged, priority switches to ADB, serial enriched.
        match reg.register_link(
            sample_hello("p1/shop", TransportKind::Adb),
            TransportKind::Adb,
            Some("SER-1".into()),
            2,
            adb_tx,
            CancellationToken::new(),
        ) {
            RegisterOutcome::Updated {
                info,
                replaced_link_cancel,
            } => {
                assert!(replaced_link_cancel.is_none());
                assert_eq!(info.active_transport, TransportKind::Adb);
                assert_eq!(info.transports, vec![TransportKind::Adb, TransportKind::Lan]);
                assert_eq!(info.serial.as_deref(), Some("SER-1"));
            }
            _ => panic!("expected Updated"),
        }

        // 3. ADB unplugs -> seamlessly fails over to LAN while keeping remembered serial.
        match reg.unregister_link("p1/shop", &TransportKind::Adb, 2) {
            UnregisterOutcome::Updated(info) => {
                assert_eq!(info.active_transport, TransportKind::Lan);
                assert_eq!(info.transports, vec![TransportKind::Lan]);
                assert_eq!(info.serial.as_deref(), Some("SER-1"));
            }
            _ => panic!("expected Updated failover"),
        }

        // 4. Stale link_id unregister is a no-op.
        assert!(matches!(
            reg.unregister_link("p1/shop", &TransportKind::Lan, 999),
            UnregisterOutcome::Noop
        ));

        // 5. LAN closes -> peer goes offline.
        assert!(matches!(
            reg.unregister_link("p1/shop", &TransportKind::Lan, 1),
            UnregisterOutcome::Offline { .. }
        ));
        assert_eq!(reg.peer_count(), 0);
    }
}
