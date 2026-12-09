//! Session-wide limits and preferences for the Hub and its Clients.
use crate::{ConnektError, Result, TransportKind};
use serde::{de, Deserialize, Serialize};

pub const CAP_CONNECTION_POLICY: &str = "connection_policy_v1";

/// Physical/network transport path configured by Hub or Client.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportPath {
    Usb,
    Lan,
}

impl TransportPath {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Usb => "usb",
            Self::Lan => "lan",
        }
    }
}

/// Allowed connection types and their optional order of preference.
/// Values are `usb` (verified wired USB) and `lan` (a WebSocket).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectionPolicy {
    pub allow: Vec<String>,
    pub prefer: Vec<String>,
}

impl ConnectionPolicy {
    /// Converts an ordered list of unique [`TransportPath`] entries into a wire [`ConnectionPolicy`].
    ///
    /// A single entry restricts the session to that transport. Multiple entries allow all listed
    /// paths and encode the order as preference.
    pub fn from_transports(transports: &[TransportPath]) -> Result<Self> {
        if transports.is_empty() {
            return Err(ConnektError::InvalidArgument(
                "transports must contain usb, lan, or both".into(),
            ));
        }
        let mut allow = Vec::with_capacity(transports.len());
        for path in transports {
            let name = path.as_str().to_string();
            if allow.contains(&name) {
                return Err(ConnektError::InvalidArgument(
                    "transports must not contain duplicates".into(),
                ));
            }
            allow.push(name);
        }
        let prefer = if allow.len() > 1 { allow.clone() } else { Vec::new() };
        Ok(Self { allow, prefer })
    }
}

impl Default for ConnectionPolicy {
    fn default() -> Self {
        Self { allow: vec!["usb".into(), "lan".into()], prefer: Vec::new() }
    }
}

// A derived struct also accepts positional arrays such as [["usb"]]. Both
// CLI configuration and HELLO must explicitly name the required allow field.
impl<'de> Deserialize<'de> for ConnectionPolicy {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> std::result::Result<Self, D::Error> {
        struct PolicyObject;
        impl<'de> de::Visitor<'de> for PolicyObject {
            type Value = ConnectionPolicy;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object with allow and optional prefer")
            }

            fn visit_map<M: de::MapAccess<'de>>(
                self,
                map: M,
            ) -> std::result::Result<Self::Value, M::Error> {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    allow: Vec<String>,
                    #[serde(default)]
                    prefer: Vec<String>,
                }
                let Fields { allow, prefer } =
                    Fields::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(ConnectionPolicy { allow, prefer })
            }
        }
        input.deserialize_map(PolicyObject)
    }
}

impl ConnectionPolicy {
    /// Validate before starting transports or applying a peer's request.
    pub fn validate(&self) -> Result<()> {
        if self.allow.is_empty() {
            return Err(ConnektError::InvalidArgument(
                "connection.allow must contain usb or lan".into(),
            ));
        }
        for (name, values) in [("allow", &self.allow), ("prefer", &self.prefer)] {
            for (i, value) in values.iter().enumerate() {
                if !matches!(value.as_str(), "usb" | "lan")
                    || values[..i].contains(value)
                    || !self.allow.contains(value)
                {
                    return Err(ConnektError::InvalidArgument(format!(
                        "connection.{name} must contain unique allowed values (usb or lan)"
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn allows(&self, name: &str) -> bool {
        self.allow.iter().any(|v| v == name)
    }

    pub(crate) fn allows_kind(&self, kind: &TransportKind) -> bool {
        kind.policy_path().is_some_and(|path| self.allows(path))
    }

    pub(crate) fn negotiate(
        hub: Option<&Self>,
        client: Option<&Self>,
    ) -> std::result::Result<Option<Self>, &'static str> {
        if hub.is_none() && client.is_none() {
            return Ok(None);
        }
        let allow: Vec<_> = ["usb", "lan"]
            .into_iter()
            .filter(|kind| {
                hub.is_none_or(|p| p.allows(kind)) && client.is_none_or(|p| p.allows(kind))
            })
            .map(String::from)
            .collect();
        if allow.is_empty() {
            return Err("NO_COMMON_TRANSPORT");
        }
        // Only a preference within the allowed intersection can affect routing.
        let prefer = [hub, client]
            .into_iter()
            .flatten()
            .map(|p| {
                p.prefer
                    .iter()
                    .filter(|k| allow.contains(k))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .find(|list| !list.is_empty())
            .unwrap_or_default();
        Ok(Some(Self { allow, prefer }))
    }

    pub(crate) fn check_transport(
        &self,
        kind: &TransportKind,
        wired_usb: bool,
    ) -> std::result::Result<(), &'static str> {
        if !self.allows_kind(kind) {
            return Err("TRANSPORT_NOT_ALLOWED");
        }
        if kind.is_usb() && !wired_usb {
            return Err("USB_NOT_VERIFIED");
        }
        Ok(())
    }
}

/// Live health and directional performance metrics for one active transport path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathInfo {
    pub transport: TransportKind,
    /// Physical bottleneck group (`"usb"`, `"lan"`, etc.).
    pub group: String,
    pub healthy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_ms: Option<u32>,
    #[serde(default)]
    pub tx_bytes_per_sec: u64,
    #[serde(default)]
    pub rx_bytes_per_sec: u64,
    #[serde(default)]
    pub queued_bytes: u64,
}

/// A snapshot of the paths actually registered for a Client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionInfo {
    pub status: String,
    pub active: Option<TransportKind>,
    pub standby: Vec<TransportKind>,
    pub blocked: Vec<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathInfo>,
}

impl Default for ConnectionInfo {
    fn default() -> Self {
        Self {
            status: "recovering".into(),
            active: None,
            standby: Vec::new(),
            blocked: Vec::new(),
            reason: "all_links_lost".into(),
            paths: Vec::new(),
        }
    }
}
