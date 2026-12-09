//! Verified transfers over the existing binary stream transport.
pub(crate) mod admission;
mod checkpoint_lease;
pub(crate) mod multipath;
pub(crate) const PREFIX: &str = "__connekt.file.v1/";

mod receive;
mod send;
pub use multipath::{FileSegment, FileSegmentState, PathTransferStats};
#[doc(hidden)]
pub use multipath::fast_fingerprint_file;
#[doc(hidden)]
pub use receive::publish_node_temp;
pub(crate) use receive::Inbox;
pub use receive::{FileSaveOptions, IncomingFile};
pub use send::{FileProgress, FileResult, FileSendOptions, FileStage, FileStatus, FileTargets};

use crate::{ConnektError, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const WINDOW: u64 = 4 * crate::DEFAULT_STREAM_CHUNK_SIZE as u64;
const IDLE: Duration = Duration::from_secs(30);
const META_MAX_BYTES: usize = 8 * 1024;
const REQUEST_MAX_BYTES: usize = 16 * 1024;
const RANDOM_ID_BYTES: usize = 16;

fn valid_meta_size(meta: &impl Serialize) -> bool {
    serde_json::to_vec(meta).is_ok_and(|bytes| bytes.len() <= META_MAX_BYTES)
}

/// Confirmation returned after the receiver verifies and commits the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReceipt {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

fn valid_name(name: &str) -> bool {
    if name.trim().is_empty()
        || name.len() > 255
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    // Check Windows device names on every platform, even with an extension.
    let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
    !matches!(
        stem.to_ascii_uppercase().as_bytes(),
        b"CON"
            | b"PRN"
            | b"AUX"
            | b"NUL"
            | [b'C', b'O', b'M', b'1'..=b'9']
            | [b'L', b'P', b'T', b'1'..=b'9']
    )
}

fn valid_id(value: &str) -> bool {
    value.len() <= 256 && !value.trim().is_empty()
}

fn random_id() -> Result<String> {
    let mut bytes = [0u8; RANDOM_ID_BYTES];
    crate::hub::fill_os_random(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}

fn invalid(reason: &str) -> ConnektError {
    ConnektError::InvalidArgument(reason.to_owned())
}

#[cfg(test)]
mod tests {
    use super::valid_name;

    #[test]
    fn portable_names_allow_near_matches_and_measure_utf8_bytes() {
        for name in [
            "CONsole.txt",
            "COM0",
            "LPT10.dat",
            ".hidden",
            "\u{1f4be}.png",
        ] {
            assert!(valid_name(name), "{name:?}");
        }
        let name = "\u{6587}".repeat(85);
        assert!(valid_name(&name));
        assert!(!valid_name(&format!("{name}x")));
    }
}
