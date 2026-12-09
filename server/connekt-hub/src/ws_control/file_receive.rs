use super::*;
use connekt_hub::{FileProgress, FileSaveOptions, IncomingFile};
use std::sync::atomic::AtomicU64;
use tokio::sync::watch;

const PREFIX: &str = "__connekt.file.v1/";

#[derive(Deserialize, Debug)]
pub(super) struct Decision {
    directory: Option<PathBuf>,
    name: Option<String>,
    max_bytes: Option<u64>,
    reason: Option<String>,
    #[serde(default = "default_true")]
    progress: bool,
}

struct ProgressSnapshot {
    stage: FileStage,
    bytes: u64,
    segments: usize,
    event: ServerEvent,
}

impl ProgressSnapshot {
    fn from_progress(call_id: &str, p: FileProgress) -> Self {
        Self {
            stage: p.stage,
            bytes: p.bytes,
            segments: p.segments.len(),
            event: ServerEvent::FileReceiveProgress {
                call_id: call_id.to_owned(),
                peer_id: p.peer_id,
                stage: file_stage_str(p.stage).into(),
                bytes: p.bytes,
                total_bytes: p.total_bytes,
                resumed_bytes: p.resumed_bytes,
                by_path: p.by_path,
                segments: p.segments,
            },
        }
    }

    async fn json(self: Arc<Self>) -> Option<Utf8Bytes> {
        // A completed transfer can contain thousands of alternating USB/Wi-Fi ranges.
        if self.segments >= 1024 {
            tokio::task::spawn_blocking(move || serde_json::to_string(&self.event).ok())
                .await
                .ok()
                .flatten()
                .map(Utf8Bytes::from)
        } else {
            serde_json::to_string(&self.event).ok().map(Utf8Bytes::from)
        }
    }
}

async fn forward_progress(
    mut rx: watch::Receiver<Option<Arc<ProgressSnapshot>>>,
    out: &ControlOutTx,
) {
    while rx.changed().await.is_ok() {
        let Some(snapshot) = rx.borrow_and_update().clone() else {
            continue;
        };
        if snapshot.stage == FileStage::Saved {
            break;
        }
        if let Some(json) = snapshot.json().await {
            // Share at most ~2 MiB/s of intermediate range details per transfer. Retain only
            // the newest snapshot during the wait, including when the control socket is full.
            let interval = Duration::from_secs_f64(json.len() as f64 / (2.0 * 1024.0 * 1024.0))
                .clamp(Duration::from_millis(60), Duration::from_secs(5));
            out.try_send_text(json);
            tokio::time::sleep(interval).await;
        }
    }
}

async fn save_with_progress(
    file: IncomingFile,
    dir: PathBuf,
    mut options: FileSaveOptions,
    call_id: &str,
    out: &ControlOutTx,
) -> connekt_hub::Result<FileReceipt> {
    let peer = file.src.clone();
    let (tx, rx) = watch::channel(None::<Arc<ProgressSnapshot>>);
    let id = call_id.to_owned();
    options.on_progress = Some(Arc::new(move |p| {
        tx.send_if_modified(|slot| {
            if slot.as_ref().is_some_and(|previous| {
                previous.stage == FileStage::Saved
                    || (previous.stage == FileStage::Confirming && p.stage == FileStage::Sending)
                    || (previous.stage == p.stage && previous.bytes > p.bytes)
            }) {
                return false;
            }
            *slot = Some(Arc::new(ProgressSnapshot::from_progress(&id, p)));
            true
        });
    }));
    let save = file.save_to_with(dir, options);
    tokio::pin!(save);
    let result = tokio::select! {
        result = &mut save => result,
        _ = forward_progress(rx.clone(), out) => save.await,
    };
    if let Ok(receipt) = &result {
        let last = rx.borrow().clone();
        let json = if let Some(snapshot) = last.filter(|s| s.stage == FileStage::Saved) {
            snapshot.json().await
        } else {
            // Legacy sequential transfers only report bytes while writing.
            serde_json::to_string(&ServerEvent::FileReceiveProgress {
                call_id: call_id.to_owned(),
                peer_id: peer,
                stage: "saved".into(),
                bytes: receipt.size,
                total_bytes: Some(receipt.size),
                resumed_bytes: 0,
                by_path: BTreeMap::new(),
                segments: Vec::new(),
            })
            .ok()
            .map(Utf8Bytes::from)
        };
        if let Some(json) = json {
            let _ = out.send(OutgoingWsMsg::Text(json)).await;
        }
    }
    result
}

struct Pending {
    decision: Option<oneshot::Sender<Decision>>,
    cancel: Box<dyn Fn() + Send + Sync>,
}

// Each control connection owns its own offers and locally chosen destinations.
#[derive(Default)]
pub(super) struct NativeReceivers {
    channels: StdMutex<HashSet<String>>,
    pending: Arc<StdMutex<HashMap<String, Pending>>>,
    next: AtomicU64,
}

struct OfferGuard {
    pending: Arc<StdMutex<HashMap<String, Pending>>>,
    call_id: String,
    out: ControlOutTx,
    finished: bool,
}

impl Drop for OfferGuard {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.call_id);
        if !self.finished && !self.out.client_cancel.is_cancelled() {
            // The core drops its handler when the sender cancels, disconnects or times out.
            let event = ServerEvent::FileReceiveResult {
                call_id: self.call_id.clone(),
                ok: false,
                receipt: None,
                err_code: Some(ErrorCode::StreamCancelled.as_str().into()),
                err_msg: Some("File reception interrupted".into()),
            };
            let out = self.out.clone();
            tokio::spawn(async move {
                send_event(&out, &event).await;
            });
        }
    }
}

impl NativeReceivers {
    pub(super) async fn register(
        &self,
        state: &Arc<DaemonState>,
        session: &Arc<ControlSession>,
        out: &ControlOutTx,
        wire: &str,
    ) -> bool {
        let Some(ch) = wire
            .strip_prefix(PREFIX)
            .filter(|ch| !ch.trim().is_empty() && !ch.starts_with(PREFIX))
        else {
            return false;
        };
        if !session.is_loopback {
            return false;
        }
        if self.channels.lock().unwrap().contains(ch) {
            return true;
        }
        if !state.requests.reserve_native_file(session.client_id, wire) {
            return false;
        }
        let control = Arc::downgrade(session);
        let weak_state = Arc::downgrade(state);
        let raw = wire.to_owned();
        let channel = ch.to_owned();
        let out = out.clone();
        let result = state
            .hub
            .channel(ch)
            .on_file(move |file| {
                let control = control.upgrade();
                let owns = weak_state.upgrade().is_some_and(|state| {
                    state
                        .requests
                        .clients
                        .read()
                        .unwrap()
                        .get(&out.client_id)
                        .is_some_and(|(_, filter)| {
                            let filter = filter.read().unwrap();
                            filter.request_channels.contains(&raw)
                                && filter.matches(&raw, &file.src)
                        })
                });
                let channel = channel.clone();
                let out = out.clone();
                async move {
                    let Some(control) = control.filter(|_| owns) else {
                        return file.reject("File receiver is unavailable");
                    };
                    control.receivers.offer(file, channel, out).await
                }
            })
            .await;
        if result.is_err() {
            state.requests.release_native_file(session.client_id, wire);
            return false;
        }
        self.channels.lock().unwrap().insert(ch.to_owned());
        true
    }

    pub(super) async fn unregister(&self, state: &DaemonState, client_id: u64, wire: &str) {
        if let Some(ch) = wire.strip_prefix(PREFIX) {
            let owned = self.channels.lock().unwrap().remove(ch);
            if owned {
                state.hub.remove_file_handler(ch).await;
                state.requests.release_native_file(client_id, wire);
            }
        }
    }

    pub(super) fn decide(&self, id: &str, decision: Decision) {
        if let Some(tx) = self
            .pending
            .lock()
            .unwrap()
            .get_mut(id)
            .and_then(|p| p.decision.take())
        {
            let _ = tx.send(decision);
        }
    }

    pub(super) fn cancel(&self, id: &str) {
        if let Some(p) = self.pending.lock().unwrap().get(id) {
            (p.cancel)();
        }
    }

    async fn offer(
        &self,
        file: IncomingFile,
        ch: String,
        out: ControlOutTx,
    ) -> connekt_hub::Result<FileReceipt> {
        let call_id = self.next.fetch_add(1, Ordering::Relaxed).to_string();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            call_id.clone(),
            Pending {
                decision: Some(tx),
                cancel: Box::new(file.cancellation_handle()),
            },
        );
        let mut guard = OfferGuard {
            pending: self.pending.clone(),
            call_id: call_id.clone(),
            out: out.clone(),
            finished: false,
        };
        let event = ServerEvent::FileOffer {
            call_id: call_id.clone(),
            ch,
            src: file.src.clone(),
            id: file.id.clone(),
            name: file.name.clone(),
            size: file.size,
            mime: file.mime.clone(),
            meta: file.meta.clone(),
        };
        send_event(&out, &event).await;
        let result = match rx.await {
            Ok(Decision {
                directory: Some(dir),
                name,
                max_bytes,
                progress,
                ..
            }) if dir.is_absolute() => {
                let options = FileSaveOptions {
                    name,
                    max_bytes,
                    on_progress: None,
                };
                if progress {
                    save_with_progress(file, dir, options, &call_id, &out).await
                } else {
                    file.save_to_with(dir, options).await
                }
            }
            Ok(d) => file.reject(d.reason.unwrap_or_else(|| "File declined".into())),
            Err(_) => file.reject("Receiver disconnected"),
        };
        let (receipt, code, message) = match &result {
            Ok(receipt) => (Some(receipt.clone()), None, None),
            Err(e) => {
                let (code, message) = map_file_error_ref(e);
                (None, Some(code), Some(message))
            }
        };
        send_event(
            &out,
            &ServerEvent::FileReceiveResult {
                call_id,
                ok: result.is_ok(),
                receipt,
                err_code: code,
                err_msg: message,
            },
        )
        .await;
        guard.finished = true;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(bytes: u64) -> Arc<ProgressSnapshot> {
        Arc::new(ProgressSnapshot {
            bytes,
            stage: FileStage::Sending,
            segments: 0,
            event: ServerEvent::FileReceiveProgress {
                call_id: "1".into(),
                peer_id: "phone".into(),
                stage: "sending".into(),
                bytes,
                total_bytes: Some(100),
                resumed_bytes: 0,
                by_path: BTreeMap::new(),
                segments: Vec::new(),
            },
        })
    }

    #[test]
    fn blocked_serializer_and_full_control_socket_do_not_hold_the_progress_lock() {
        use connekt_hub::FileSegmentState;
        use std::sync::{atomic::AtomicU64, mpsc as sync_channel};
        use tokio::time::timeout;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let cancel = CancellationToken::new();
            let (out, _blocked_socket) =
                ControlOutTx::channel(1, 1, 65536, Duration::from_secs(1), cancel.clone());
            assert!(out.try_send_text("occupied".into()));
            let (release, waiting) = sync_channel::channel();
            let (entered, occupied) = oneshot::channel();
            let occupied_worker = tokio::task::spawn_blocking(move || {
                entered.send(()).unwrap();
                // A timeout also allows the regression test to stop on failure.
                waiting.recv_timeout(Duration::from_secs(5)).ok();
            });
            occupied.await.unwrap();

            let (tx, rx) = watch::channel(None);
            let last = rx.clone();
            let reader = tokio::spawn(async move { forward_progress(rx, &out).await });
            let mut large = Arc::try_unwrap(snapshot(0)).ok().unwrap();
            large.segments = 20_480;
            if let ServerEvent::FileReceiveProgress { segments, .. } = &mut large.event {
                segments.extend((0..large.segments as u64).map(|i| FileSegment {
                    start: i * 65536,
                    end: (i + 1) * 65536,
                    transport: if i % 2 == 0 { "usb" } else { "lan" }.into(),
                    state: FileSegmentState::Done,
                }));
            }
            let large = Arc::new(large);
            tx.send_replace(Some(large.clone()));
            // The observer, the watch slot and the queued serialization closure each own the
            // same snapshot. Serialization cannot finish until the blocking worker is released.
            timeout(Duration::from_secs(2), async {
                while Arc::strong_count(&large) < 3 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();

            let written = Arc::new(AtomicU64::new(0));
            let mut workers = Vec::new();
            for _ in 0..2 {
                let tx = tx.clone();
                let written = written.clone();
                let (finished, done) = oneshot::channel();
                std::thread::spawn(move || {
                    // Exercise the same synchronous watch write as the disk callback while
                    // completed file offsets cross 4 GiB and neither JSON nor the socket runs.
                    for _ in 0..4096 {
                        let bytes = written.fetch_add(1024 * 1024, Ordering::Relaxed) + 1024 * 1024;
                        tx.send_if_modified(|slot| {
                            if slot.as_ref().is_some_and(|s| s.bytes >= bytes) {
                                return false;
                            }
                            *slot = Some(snapshot(bytes));
                            true
                        });
                    }
                    let _ = finished.send(());
                });
                workers.push(done);
            }
            for done in workers {
                timeout(Duration::from_secs(2), done)
                    .await
                    .unwrap()
                    .unwrap();
            }
            assert_eq!(
                last.borrow().as_ref().unwrap().bytes,
                8 * 1024 * 1024 * 1024
            );
            assert!(!cancel.is_cancelled());
            release.send(()).unwrap();
            occupied_worker.await.unwrap();
            drop(tx);
            timeout(Duration::from_secs(2), reader)
                .await
                .unwrap()
                .unwrap();
        });
    }

    #[tokio::test]
    async fn progress_burst_only_keeps_its_latest_snapshot() {
        let (out, mut wire) = ControlOutTx::channel(
            1,
            16,
            65536,
            Duration::from_secs(1),
            CancellationToken::new(),
        );
        let (tx, rx) = watch::channel(None);
        let reader = tokio::spawn(async move { forward_progress(rx, &out).await });
        tx.send_replace(Some(snapshot(1)));
        let (first, _) = wire.recv().await.unwrap();
        let OutgoingWsMsg::Text(first) = first else {
            panic!("expected text")
        };
        let first: serde_json::Value = serde_json::from_str(first.as_str()).unwrap();
        assert_eq!(first["bytes"], 1);
        for size in 2..=100 {
            tx.send_replace(Some(snapshot(size)));
        }
        let (latest, _) = wire.recv().await.unwrap();
        let OutgoingWsMsg::Text(latest) = latest else {
            panic!("expected text")
        };
        let latest: serde_json::Value = serde_json::from_str(latest.as_str()).unwrap();
        assert_eq!(latest["bytes"], 100);
        drop(tx);
        reader.await.unwrap();
        assert!(wire.recv().await.is_none());
    }

    #[tokio::test]
    async fn offer_guard_drop_and_error_mapping_emit_unified_error_codes() {
        let (out, mut wire) = ControlOutTx::channel(
            1,
            8,
            65536,
            Duration::from_secs(1),
            CancellationToken::new(),
        );
        let pending = Arc::new(StdMutex::new(HashMap::new()));
        {
            let _guard = OfferGuard {
                pending: pending.clone(),
                call_id: "c-drop".into(),
                out: out.clone(),
                finished: false,
            };
        }
        let (msg, _) = tokio::time::timeout(Duration::from_secs(2), wire.recv())
            .await
            .unwrap()
            .unwrap();
        let OutgoingWsMsg::Text(text) = msg else {
            panic!("expected text");
        };
        let ev: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(ev["event"], "file_receive_result");
        assert_eq!(ev["call_id"], "c-drop");
        assert_eq!(ev["ok"], false);
        assert_eq!(ev["err_code"], "STREAM_CANCELLED");

        assert_eq!(
            map_file_error_ref(&ConnektError::FileRejected("no".into())).0,
            "STREAM_REJECTED"
        );
        assert_eq!(
            map_file_error_ref(&ConnektError::FileCancelled).0,
            "STREAM_CANCELLED"
        );
        assert_eq!(
            map_file_error_ref(&ConnektError::FileTransfer("mismatch".into())).0,
            "FILE_ERROR"
        );
        assert_eq!(
            map_file_error_ref(&ConnektError::Timeout(Duration::from_secs(5))).0,
            "TIMEOUT"
        );
        assert_eq!(
            map_file_error_ref(&ConnektError::PeerOffline("p1".into())).0,
            "PEER_OFFLINE"
        );
        assert_eq!(
            map_file_error_ref(&ConnektError::InvalidArgument("bad".into())).0,
            "INVALID_REQUEST"
        );
    }

    #[test]
    fn receive_progress_omits_unknown_total_bytes_in_json() {
        let unknown = serde_json::to_value(ServerEvent::FileReceiveProgress {
            call_id: "c1".into(),
            peer_id: "phone".into(),
            stage: "sending".into(),
            bytes: 42,
            total_bytes: None,
            resumed_bytes: 0,
            by_path: BTreeMap::new(),
            segments: Vec::new(),
        })
        .unwrap();
        assert_eq!(unknown["event"], "file_receive_progress");
        assert_eq!(unknown["bytes"], 42);
        assert!(unknown.get("total_bytes").is_none());

        let known = serde_json::to_value(ServerEvent::FileReceiveProgress {
            call_id: "c2".into(),
            peer_id: "phone".into(),
            stage: "sending".into(),
            bytes: 42,
            total_bytes: Some(100),
            resumed_bytes: 0,
            by_path: BTreeMap::new(),
            segments: Vec::new(),
        })
        .unwrap();
        assert_eq!(known["total_bytes"], 100);
    }
}
