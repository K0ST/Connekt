pub mod frame;
pub mod messages;

pub use frame::{
    read_frame, write_frame, Frame, FrameType, DEFAULT_MAX_PAYLOAD_LEN, FIXED_HEADER_LEN,
    FLAG_HAS_SEQ, FLAG_IS_ERROR, MAGIC, PROTOCOL_VERSION, SEQ_FIELD_LEN,
};
pub use messages::{
    AppHeader, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader, RouteHeader, TransportKind,
    CAP_RELIABLE_FAILOVER, PEER_BROADCAST, PEER_PC,
};

// Keep Hub IDs even for current SDKs, but away from the sequential IDs issued
// by 0.1.0. Reserve a positive i32 range so old signed clients work as well.
const HUB_STREAM_ID_BASE: u32 = 1 << 30;

pub(crate) fn hub_stream_id(sequence: u32) -> u32 {
    HUB_STREAM_ID_BASE | (sequence.wrapping_mul(2) & (HUB_STREAM_ID_BASE - 1))
}

#[doc(hidden)]
pub fn is_hub_stream_id(id: u32) -> bool {
    id & 1 == 0 && (HUB_STREAM_ID_BASE..2 * HUB_STREAM_ID_BASE).contains(&id)
}

// Published 0.1.0 senders allocate sequential IDs. A reconnect may begin
// on an even ID, so detecting consecutive IDs would lose valid transfers.
#[doc(hidden)]
pub fn valid_client_stream_id(id: u32, strict: bool) -> bool {
    id & 1 == 1 || (!strict && id != 0 && id < HUB_STREAM_ID_BASE)
}

pub const CAP_STRICT_STREAM_IDS: &str = "strict_stream_ids";

#[cfg(test)]
mod stream_id_tests {
    use super::*;

    #[test]
    fn hub_ids_are_disjoint_from_legacy_and_strict_clients_even_after_wrap() {
        for seq in [0, 1, 2, (1 << 29) - 1, 1 << 29, u32::MAX] {
            let id = hub_stream_id(seq);
            assert!(is_hub_stream_id(id) && id <= i32::MAX as u32);
            assert!(!valid_client_stream_id(id, false));
            assert!(!valid_client_stream_id(id, true));
        }
        assert!(!valid_client_stream_id(0, false));
        assert!(!valid_client_stream_id(2, true));
        assert!(valid_client_stream_id(2, false));
        assert!(valid_client_stream_id(u32::MAX, true));
    }
}
