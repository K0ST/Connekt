pub use crate::connection::CAP_CONNECTION_POLICY;
pub mod frame;
pub mod messages;

pub use frame::{
    read_frame, write_frame, Frame, FrameType, DEFAULT_MAX_PAYLOAD_LEN, FIXED_HEADER_LEN,
    FLAG_HAS_SEQ, FLAG_IS_ERROR, MAGIC, PROTOCOL_VERSION, SEQ_FIELD_LEN,
};
pub use messages::{
    AppHeader, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader, RouteHeader, TransportKind,
    CAP_MULTIPATH_V1, CAP_PARALLEL_LINKS, CAP_RELIABLE_FAILOVER, PEER_BROADCAST, PEER_PC,
};

// The Hub uses even IDs in the upper half of the positive i32 range.
const HUB_STREAM_ID_BASE: u32 = 1 << 30;

pub(crate) fn hub_stream_id(sequence: u32) -> u32 {
    HUB_STREAM_ID_BASE | (sequence.wrapping_mul(2) & (HUB_STREAM_ID_BASE - 1))
}

#[doc(hidden)]
pub fn is_hub_stream_id(id: u32) -> bool {
    id & 1 == 0 && (HUB_STREAM_ID_BASE..2 * HUB_STREAM_ID_BASE).contains(&id)
}

/// Device and control clients always open streams with nonzero odd IDs.
#[doc(hidden)]
pub fn valid_client_stream_id(id: u32) -> bool {
    id & 1 == 1
}

#[cfg(test)]
mod stream_id_tests {
    use super::*;

    #[test]
    fn stream_directions_stay_disjoint_even_after_wrap() {
        for seq in [0, 1, 2, (1 << 29) - 1, 1 << 29, u32::MAX] {
            let id = hub_stream_id(seq);
            assert!(is_hub_stream_id(id) && id <= i32::MAX as u32);
            assert!(!valid_client_stream_id(id));
        }
        assert!(!valid_client_stream_id(0));
        assert!(!valid_client_stream_id(2));
        assert!(valid_client_stream_id(1));
        assert!(valid_client_stream_id(u32::MAX));
    }
}
