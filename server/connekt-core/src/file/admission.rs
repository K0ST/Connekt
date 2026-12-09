//! The Hub admits offers before the sender opens the source or a stream. Queued
//! offers poll with the same key. No peer reader waits on a scheduling permit.
use super::{valid_id, valid_name, PREFIX};
use crate::{ConnektError, Result, StreamMeta};
use bytes::Bytes;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

pub(crate) const ACTIVE: usize = 4;
const WAITING: usize = 64;
const MAX_MP_STREAMS: usize = 4;
const SMALL_FILE_SLOT_BYTES: u64 = 64 * 1024;
pub(crate) const CAPACITY: usize = ACTIVE + WAITING;
const QUEUE_LEASE: Duration = Duration::from_secs(10);
const OFFER_LEASE: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Key {
    src: String,
    dst: String,
    channel: String,
    id: String,
    attempt: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Waiting,
    Offered,
    Accepted,
    Streaming,
}

struct Entry {
    key: Key,
    seen: Instant,
    phase: Phase,
    multipath: bool,
    small: bool,
    open_streams: usize,
    verify_size: Option<u64>,
    sender_verified: u64,
    receiver_verified: u64,
    generation: Arc<()>,
}

#[derive(Clone, Default)]
pub(crate) struct Admission(Arc<Mutex<VecDeque<Entry>>>, Arc<tokio::sync::Notify>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotKind {
    Offer,
    Commit,
    Stream,
}

/// A dropped request removes its offer, and a dropped stream removes its grant.
/// The generation check protects a new session reusing the same attempt ID.
pub(crate) struct Slot {
    owner: Admission,
    generation: Arc<()>,
    release: bool,
    kind: SlotKind,
    is_multipath: bool,
    last_data: Mutex<(Instant, Instant)>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if self.release {
            let mut q = self.owner.0.lock().unwrap();
            if self.kind == SlotKind::Stream {
                if let Some(e) = q
                    .iter_mut()
                    .find(|e| Arc::ptr_eq(&e.generation, &self.generation))
                {
                    e.open_streams = e.open_streams.saturating_sub(1);
                    if self.is_multipath {
                        e.seen = Instant::now();
                        if e.open_streams == 0 {
                            e.phase = Phase::Accepted;
                        }
                        return;
                    }
                    if e.open_streams > 0 {
                        return;
                    }
                }
            }
            q.retain(|e| !Arc::ptr_eq(&e.generation, &self.generation));
        }
    }
}

impl Slot {
    pub(crate) fn is_multipath(&self) -> bool {
        self.is_multipath
    }

    pub(crate) fn activity(&self) {
        let now = Instant::now();
        let refresh_entry = {
            let mut guard = self.last_data.lock().unwrap();
            guard.0 = now;
            if now.duration_since(guard.1) >= Duration::from_secs(1) {
                guard.1 = now;
                true
            } else {
                false
            }
        };
        if refresh_entry {
            let mut q = self.owner.0.lock().unwrap();
            if let Some(e) = q
                .iter_mut()
                .find(|e| Arc::ptr_eq(&e.generation, &self.generation))
            {
                e.seen = now;
            }
        }
    }

    pub(crate) fn revoked(&self) -> bool {
        !self
            .owner
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|entry| Arc::ptr_eq(&entry.generation, &self.generation))
    }

    pub(crate) fn stalled(&self) -> bool {
        self.last_data.lock().unwrap().0.elapsed() > OFFER_LEASE
    }

    pub(crate) fn response(mut self, payload: &Bytes) {
        let Ok(v) = serde_json::from_slice::<Value>(payload) else {
            return;
        };
        match self.kind {
            SlotKind::Offer => {
                if v["status"] == "accepted" {
                    let mut entries = self.owner.0.lock().unwrap();
                    if let Some(e) = entries
                        .iter_mut()
                        .find(|e| Arc::ptr_eq(&e.generation, &self.generation))
                    {
                        e.phase = Phase::Accepted;
                        e.multipath = v["multipath"].as_bool() == Some(true);
                        if !e.multipath || v["verify_progress_v1"] != true {
                            e.verify_size = None;
                        }
                        e.seen = Instant::now();
                        self.release = false;
                    }
                }
            }
            SlotKind::Commit => {
                if matches!(
                    v["status"].as_str(),
                    Some("saved" | "failed" | "rejected" | "cancelled")
                ) {
                    let mut entries = self.owner.0.lock().unwrap();
                    if let Some(index) = entries
                        .iter()
                        .position(|e| Arc::ptr_eq(&e.generation, &self.generation))
                    {
                        if entries
                            .remove(index)
                            .is_some_and(|e| e.phase == Phase::Streaming)
                        {
                            self.owner.1.notify_one();
                        }
                    }
                } else if v["status"] == "receiving" {
                    let mut entries = self.owner.0.lock().unwrap();
                    if let Some(e) = entries
                        .iter_mut()
                        .find(|e| Arc::ptr_eq(&e.generation, &self.generation))
                    {
                        if let Some(size) = e.verify_size {
                            if let Some(n) = v["verified_bytes"]
                                .as_u64()
                                .filter(|&n| n > e.receiver_verified && n <= size)
                            {
                                e.receiver_verified = n;
                                e.seen = Instant::now();
                            }
                        } else {
                            e.seen = Instant::now();
                        }
                    }
                }
            }
            SlotKind::Stream => {}
        }
    }
}

impl Admission {
    pub(crate) async fn cancelled(&self) {
        self.1.notified().await;
    }

    pub(crate) fn disconnect(&self, peer: &str) {
        self.0
            .lock()
            .unwrap()
            .retain(|e| e.key.src != peer && e.key.dst != peer);
    }

    pub(crate) fn request(
        &self,
        src: &str,
        dst: &str,
        channel: &str,
        payload: &Bytes,
    ) -> std::result::Result<Option<Slot>, Bytes> {
        if !channel.starts_with(PREFIX) {
            return Ok(None);
        }
        let invalid = Bytes::from_static(br#"{"status":"failed","reason":"Invalid file request"}"#);
        if payload.len() > super::REQUEST_MAX_BYTES || channel.len() > 1024 {
            return Err(invalid);
        }
        let json: Value = serde_json::from_slice(payload).map_err(|_| invalid.clone())?;
        let valid = |field: &str| json[field].as_str().filter(|v| valid_id(v));
        let key = Key {
            src: src.into(),
            dst: dst.into(),
            channel: channel.into(),
            id: valid("id").ok_or_else(|| invalid.clone())?.into(),
            attempt: valid("attempt").ok_or_else(|| invalid.clone())?.into(),
        };
        if matches!(json["op"].as_str(), Some("cancel" | "interrupt")) {
            let mut q = self.0.lock().unwrap();
            if let Some(index) = q.iter().position(|e| e.key == key) {
                if q.remove(index).is_some_and(|e| e.phase == Phase::Streaming) {
                    // A sender may have lost its STREAM_CLOSE. Wake the hub
                    // to retire an open route, even if no new data arrives.
                    self.1.notify_one();
                }
            }
            return Ok(None);
        }
        if json["op"] == "commit" {
            let now = Instant::now();
            let q = self.0.lock().unwrap();
            let slot = q.iter().find(|e| e.key == key).map(|e| Slot {
                owner: self.clone(),
                generation: e.generation.clone(),
                release: false,
                kind: SlotKind::Commit,
                is_multipath: e.multipath,
                last_data: Mutex::new((now, now)),
            });
            return Ok(slot);
        }
        if json["op"] == "progress" {
            if let Some(n) = json["verified_bytes"].as_u64() {
                let mut q = self.0.lock().unwrap();
                if let Some(e) = q
                    .iter_mut()
                    .find(|e| e.key == key && matches!(e.phase, Phase::Accepted | Phase::Streaming))
                {
                    if e.verify_size
                        .is_some_and(|size| n <= size && n > e.sender_verified)
                    {
                        e.sender_verified = n;
                        e.seen = Instant::now();
                    }
                }
            }
            return Ok(None);
        }
        if json["op"] != "offer" {
            return Ok(None);
        }
        // Reject malformed offers before forwarding or reserving a slot.
        if !json["name"].as_str().is_some_and(valid_name) {
            return Err(Bytes::from_static(
                br#"{"status":"rejected","reason":"Invalid file name"}"#,
            ));
        }
        // A missing application map means empty.
        if let Some(meta) = json.get("meta") {
            if !meta
                .as_object()
                .is_some_and(|m| m.values().all(Value::is_string))
                || !super::valid_meta_size(meta)
            {
                return Err(Bytes::from_static(
                    br#"{"status":"rejected","reason":"Invalid file metadata"}"#,
                ));
            }
        }
        let mut q = self.0.lock().unwrap();
        q.retain(|e| match e.phase {
            Phase::Waiting => e.seen.elapsed() < QUEUE_LEASE,
            Phase::Offered | Phase::Accepted => e.seen.elapsed() < OFFER_LEASE,
            Phase::Streaming => true,
        });
        let queued = Bytes::from_static(br#"{"status":"queued"}"#);
        let exists = q.iter().any(|e| e.key == key);
        if !exists {
            q.push_back(Entry {
                key: key.clone(),
                seen: Instant::now(),
                phase: Phase::Waiting,
                multipath: false,
                small: json["small_file_slot_v1"].as_bool() == Some(true)
                    && json["size"]
                        .as_u64()
                        .is_some_and(|n| n <= SMALL_FILE_SLOT_BYTES),
                open_streams: 0,
                verify_size: if json["verify_progress_v1"] == true {
                    json["size"].as_u64()
                } else {
                    None
                },
                sender_verified: 0,
                receiver_verified: 0,
                generation: Arc::new(()),
            });
        }
        // Preserve FIFO within each directional pair and class, across channels.
        // An opt-in small file may run beside one ordinary file. Both use one
        // of the same global slots. A retry keeps the original classification.
        let mut pairs: Vec<_> = q
            .iter()
            .filter(|e| e.phase != Phase::Waiting)
            .map(|e| (&e.key.src, &e.key.dst, e.small))
            .collect();
        let active = pairs.len();
        let mut admit = false;
        for e in q.iter().filter(|e| e.phase == Phase::Waiting) {
            if pairs.len() >= ACTIVE {
                break;
            }
            let pair = (&e.key.src, &e.key.dst, e.small);
            if pairs.contains(&pair) {
                continue;
            }
            if e.key == key {
                admit = true;
                break;
            }
            pairs.push(pair);
        }
        if !admit && !exists && q.len() - active > WAITING {
            q.pop_back();
            return Err(Bytes::from_static(
                br#"{"status":"failed","reason":"QUEUE_FULL"}"#,
            ));
        }
        let e = q.iter_mut().find(|e| e.key == key).unwrap();
        if e.phase != Phase::Waiting {
            return Err(queued);
        }
        let now = Instant::now();
        e.seen = now;
        if !admit {
            return Err(queued);
        }
        e.phase = Phase::Offered;
        Ok(Some(Slot {
            owner: self.clone(),
            generation: e.generation.clone(),
            release: true,
            kind: SlotKind::Offer,
            is_multipath: false,
            last_data: Mutex::new((now, now)),
        }))
    }

    pub(crate) fn open(
        &self,
        src: &str,
        dst: &str,
        channel: &str,
        meta: &StreamMeta,
    ) -> Result<Option<Slot>> {
        if !channel.starts_with(PREFIX) {
            return Ok(None);
        }
        let is_mp = meta.get("mp").is_some_and(|v| v == "1");
        let mut q = self.0.lock().unwrap();
        let found = q.iter_mut().find(|e| {
            let phase_ok = e.phase == Phase::Accepted
                || (e.phase == Phase::Streaming
                    && e.multipath
                    && is_mp
                    && e.open_streams < MAX_MP_STREAMS);
            phase_ok
                && e.seen.elapsed() < OFFER_LEASE
                && e.key.src == src
                && e.key.dst == dst
                && e.key.channel == channel
                && meta.get("file").is_some_and(|v| v == "1")
                && meta.get("id") == Some(&e.key.id)
                && meta.get("attempt") == Some(&e.key.attempt)
        });
        let Some(e) = found else {
            return Err(ConnektError::InvalidArgument(
                "file stream has no accepted offer".into(),
            ));
        };
        let now = Instant::now();
        e.phase = Phase::Streaming;
        e.open_streams += 1;
        e.seen = now;
        Ok(Some(Slot {
            owner: self.clone(),
            generation: e.generation.clone(),
            release: true,
            kind: SlotKind::Stream,
            is_multipath: e.multipath && is_mp,
            last_data: Mutex::new((now, now)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn offer(n: usize) -> Bytes {
        format!(r#"{{"op":"offer","id":"doc","attempt":"{n}","name":"test"}}"#).into()
    }
    #[test]
    fn pair_is_directional_and_generation_safe() {
        let a = Admission::default();
        let old = a.request("a", "b", PREFIX, &offer(0)).unwrap().unwrap();
        assert!(a.request("a", "b", PREFIX, &offer(0)).is_err());
        assert!(a.request("a", "b", PREFIX, &offer(1)).is_err());
        let reverse = a.request("b", "a", PREFIX, &offer(2)).unwrap().unwrap();
        a.disconnect("a");
        let next = a.request("a", "b", PREFIX, &offer(0)).unwrap().unwrap();
        drop((old, reverse));
        assert!(a.request("a", "b", PREFIX, &offer(1)).is_err());
        drop(next);
        assert!(a.request("a", "b", PREFIX, &offer(1)).is_ok());
    }
    #[test]
    fn queue_is_bounded_and_fair() {
        let a = Admission::default();
        let send = |n| a.request("pc", &format!("p{n}"), PREFIX, &offer(n));
        let mut held: Vec<_> = (0..ACTIVE).map(|n| send(n).unwrap()).collect();
        for n in ACTIVE..ACTIVE + WAITING {
            assert_eq!(send(n).err().unwrap(), r#"{"status":"queued"}"#);
        }
        assert_eq!(
            send(70).err().unwrap(),
            r#"{"status":"failed","reason":"QUEUE_FULL"}"#
        );
        held.pop();
        assert!(send(ACTIVE + 1).is_err());
        assert!(send(ACTIVE).is_ok());
    }
    #[test]
    fn resumed_commit_releases_entry_immediately_without_lockout() {
        let a = Admission::default();
        let offer_slot = a.request("a", "b", PREFIX, &offer(0)).unwrap().unwrap();
        let accepted = Bytes::from_static(
            br#"{"status":"accepted","multipath":true,"completed_ranges":[[0,1048576]]}"#,
        );
        offer_slot.response(&accepted);

        // While 100%-resumed transfer is awaiting commit (0 streams opened), another offer is queued.
        assert_eq!(
            a.request("a", "b", PREFIX, &offer(1)).err().unwrap(),
            r#"{"status":"queued"}"#
        );

        // Commit response ("saved") immediately releases the entry so the next offer succeeds.
        let commit_req =
            Bytes::from_static(br#"{"op":"commit","id":"doc","attempt":"0","size":1048576}"#);
        let commit_slot = a.request("a", "b", PREFIX, &commit_req).unwrap().unwrap();
        commit_slot.response(&Bytes::from_static(br#"{"status":"saved"}"#));

        assert!(a.request("a", "b", PREFIX, &offer(1)).is_ok());
    }
    #[test]
    fn multipath_stream_drop_keeps_entry_until_commit_finishes() {
        let a = Admission::default();
        let offer_slot = a.request("a", "b", PREFIX, &offer(0)).unwrap().unwrap();
        offer_slot.response(&Bytes::from_static(
            br#"{"status":"accepted","multipath":true}"#,
        ));
        let meta: StreamMeta = [
            ("file".into(), "1".into()),
            ("mp".into(), "1".into()),
            ("id".into(), "doc".into()),
            ("attempt".into(), "0".into()),
        ]
        .into_iter()
        .collect();
        let s1 = a.open("a", "b", PREFIX, &meta).unwrap().unwrap();
        let s2 = a.open("a", "b", PREFIX, &meta).unwrap().unwrap();
        drop(s1);
        drop(s2);

        // Even after all multipath streams close, entry stays held until commit finishes.
        assert_eq!(
            a.request("a", "b", PREFIX, &offer(1)).err().unwrap(),
            r#"{"status":"queued"}"#
        );

        let commit_req = Bytes::from_static(br#"{"op":"commit","id":"doc","attempt":"0"}"#);
        let commit_slot = a.request("a", "b", PREFIX, &commit_req).unwrap().unwrap();
        commit_slot.response(&Bytes::from_static(br#"{"status":"saved"}"#));
        assert!(a.request("a", "b", PREFIX, &offer(1)).is_ok());
    }
    #[test]
    fn only_negotiated_advancing_verified_bytes_refresh_a_file_slot() {
        for accepted in [false, true] {
            let admission = Admission::default();
            let offer: Bytes = serde_json::json!({"op":"offer", "id":"f","attempt":"a","name":"f","size":100,"verify_progress_v1":true}).to_string().into();
            let grant = admission
                .request("p", "q", PREFIX, &offer)
                .unwrap()
                .unwrap();
            grant.response(&serde_json::json!({"status":"accepted","multipath":true,"verify_progress_v1":accepted}).to_string().into());
            for (value, expected) in [(2, 2), (2, 2), (101, 2), (1, 2), (55, 55)] {
                let progress = serde_json::json!({"op":"progress","id":"f","attempt":"a","verified_bytes":value}).to_string().into();
                assert!(admission
                    .request("p", "q", PREFIX, &progress)
                    .unwrap()
                    .is_none());
                assert_eq!(
                    admission.0.lock().unwrap()[0].sender_verified,
                    if accepted { expected } else { 0 }
                );
            }
        }
    }

    #[test]
    fn one_small_opt_in_file_can_bypass_a_running_file_only_within_global_limits() {
        let a = Admission::default();
        let request = |src: &str, n: usize, size: Value, opt: Value| {
            let body = serde_json::json!({"op":"offer","id":"doc","attempt":n.to_string(),
                "name":"test","size":size,"small_file_slot_v1":opt})
            .to_string()
            .into();
            a.request(src, "b", PREFIX, &body)
        };
        let old = request("a", 0, 0.into(), false.into()).unwrap().unwrap();
        for (n, size, opt) in [
            (1, 65537.into(), true.into()),
            (2, Value::Null, true.into()),
            (3, 1.into(), "true".into()),
            (4, 1.into(), false.into()),
            (5, (-1).into(), true.into()),
        ] {
            assert_eq!(
                request("a", n, size, opt).err().unwrap(),
                r#"{"status":"queued"}"#
            );
        }
        let small = request("a", 6, 65536.into(), true.into()).unwrap().unwrap();
        assert!(request("a", 7, 0.into(), true.into()).is_err());
        let c = request("c", 8, 0.into(), true.into()).unwrap().unwrap();
        let d = request("d", 9, 0.into(), true.into()).unwrap().unwrap();
        assert_eq!(
            a.0.lock()
                .unwrap()
                .iter()
                .filter(|e| e.phase != Phase::Waiting)
                .count(),
            ACTIVE
        );
        assert!(request("e", 10, 1.into(), true.into()).is_err());
        drop(small);
        // Rewriting the older ordinary attempt's payload does not change its class.
        assert!(request("a", 1, 1.into(), true.into()).is_err());
        assert!(request("a", 7, 0.into(), true.into()).is_ok());
        drop((old, c, d));
    }
}
