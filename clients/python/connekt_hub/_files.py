"""Verified file transfers over ordinary Connekt requests and unicast streams."""

from concurrent.futures import Future, wait
from contextlib import suppress
from dataclasses import dataclass, field
import errno
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple, Union, overload
from uuid import uuid4

from ._control import (
    ConnektChannel, ConnektError, ControlConnection, DEFAULT_STREAM_CHUNK_SIZE,
    InboundStream, IncomingRequest, Subscription, Target, TargetInput,
    _FILE_PREFIX as _PREFIX, _FILE_WINDOW as _WINDOW,
)

_IDLE = 30
_RECEIPT_TTL = 120
_MAX_REQUEST_BYTES = 16_384
_PROGRESS_INTERVAL = 0.06
_LINK_UNSUPPORTED_ERRNOS = frozenset(
    code
    for code in (
        errno.EPERM,
        errno.EXDEV,
        errno.ENOSYS,
        errno.EOPNOTSUPP,
        getattr(errno, "ENOTSUP", None),
    )
    if code is not None
)
PathInput = Union[str, os.PathLike[str]]
Reply = Dict[str, Any]


@dataclass(frozen=True)
class FileReceipt:
    id: str
    name: str
    size: int
    sha256: str


@dataclass(frozen=True)
class PathTransferStats:
    bytes: int
    bytes_per_sec: int = 0


@dataclass(frozen=True)
class FileSegment:
    start: int
    end: int
    transport: str
    state: str  # "resumed" | "done" | "active"


@dataclass(frozen=True)
class FileProgress:
    """Progress snapshot for a file send or receive.

    ``stage`` is one of ``"queued"``, ``"sending"``, ``"confirming"``, or ``"saved"``.
    ``stage == "sending"`` represents active byte transfer in both send and receive directions.
    """

    peer_id: str
    stage: str
    bytes: int
    total_bytes: Optional[int]
    resumed_bytes: int = 0
    by_path: Dict[str, PathTransferStats] = field(default_factory=dict)
    segments: List[FileSegment] = field(default_factory=list)
    _cancel: Optional[Callable[[], None]] = field(default=None, repr=False, compare=False)

    def cancel(self) -> None:
        """Cancel this transfer while queued or actively transferring. Safe to call repeatedly."""
        if self._cancel is not None:
            self._cancel()


def fast_fingerprint_file(path: PathInput) -> str:
    """Fast sampling fingerprint (`fp1:<64-hex>`) matching Rust/Android/iOS."""
    p = Path(path)
    sample_len = 64 * 1024
    with p.open("rb") as f:
        f.seek(0, os.SEEK_END)
        size = f.tell()
        h = hashlib.sha256()
        h.update(b"ckfp1:")
        h.update(size.to_bytes(8, "big"))
        head_len = min(sample_len, size)
        if head_len > 0:
            f.seek(0)
            h.update(f.read(head_len))
        if size > sample_len:
            mid_start = max(0, size // 2 - sample_len // 2)
            mid_len = min(sample_len, size - mid_start)
            if mid_len > 0:
                f.seek(mid_start)
                h.update(f.read(mid_len))
            tail_start = max(0, size - sample_len)
            tail_len = size - tail_start
            if tail_len > 0:
                f.seek(tail_start)
                h.update(f.read(tail_len))
    return "fp1:" + h.hexdigest()


@dataclass(frozen=True)
class FileResult:
    peer_id: str
    status: str
    receipt: Optional[FileReceipt] = None
    error: Optional[ConnektError] = None


def _valid_text(value: Any, max_bytes: int) -> bool:
    if not isinstance(value, str) or len(value) > max_bytes:
        return False
    # Python counts four extra control characters as whitespace beyond Unicode White_Space.
    if all(c.isspace() and not "\x1c" <= c <= "\x1f" for c in value):
        return False
    try:
        return len(value.encode("utf-8")) <= max_bytes
    except UnicodeEncodeError:
        return False


def _valid_name(value: Any) -> bool:
    return (_valid_text(value, 255) and not value.endswith((".", " "))
            and not re.search(r"[/\\:\x00-\x1f\x7f-\x9f]", value)
            and not re.match(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)", value))


def _valid_id(value: Any) -> bool:
    return _valid_text(value, 256)


def _valid_count(value: Any) -> bool:
    return type(value) is int and 0 <= value <= 9_007_199_254_740_991


def _compact_json(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def _valid_meta(value: Any) -> bool:
    if not isinstance(value, dict) or not all(isinstance(k, str) and isinstance(v, str) for k, v in value.items()):
        return False
    try:
        return len(_compact_json(value).encode("utf-8")) <= 8192
    except UnicodeEncodeError:
        return False


def _checked_meta(meta: Optional[Dict[str, str]]) -> Dict[str, str]:
    if meta is None:
        return {}
    if not _valid_meta(meta):
        raise ConnektError("INVALID_REQUEST", "File meta must be a string map of at most 8192 JSON bytes")
    return dict(meta)


def _validate_send_options(
    channel: str,
    source: PathInput,
    *,
    id: Optional[str] = None,
    name: Optional[str] = None,
    mime: Optional[str] = None,
    meta: Optional[Dict[str, str]] = None,
    timeout_ms: int = 30_000,
    max_bytes_per_sec: Optional[int] = None,
) -> Tuple[Path, str, str, Dict[str, str]]:
    metadata = _checked_meta(meta)
    try:
        path = Path(source)
    except TypeError as exc:
        raise ConnektError("INVALID_REQUEST", "Invalid file options or destinations") from exc
    file_id = uuid4().hex if id is None else id
    display = path.name if name is None else name
    if mime is not None:
        if not isinstance(mime, str):
            raise ConnektError("INVALID_REQUEST", "Invalid file options or destinations")
        try:
            mime.encode("utf-8")
        except UnicodeEncodeError as exc:
            raise ConnektError("INVALID_REQUEST", "Invalid file options or destinations") from exc
    if (not isinstance(channel, str) or not channel.strip() or channel.startswith(_PREFIX)
            or not _valid_id(file_id) or not _valid_name(display)
            or not _valid_count(timeout_ms) or timeout_ms == 0
            or (max_bytes_per_sec is not None and not _valid_count(max_bytes_per_sec))):
        raise ConnektError("INVALID_REQUEST", "Invalid file options or destinations")
    return path, file_id, display, metadata


_STORAGE_CODES = {"PERMISSION_DENIED", "INSUFFICIENT_STORAGE", "DESTINATION_UNAVAILABLE", "STORAGE_UNSUPPORTED"}


def _storage_code(error: Exception) -> str:
    """Share a portable category only. OS messages can expose local paths."""
    number, win = getattr(error, "errno", None), getattr(error, "winerror", None)
    if isinstance(error, PermissionError) or number in (errno.EACCES, errno.EPERM, errno.EROFS) or win in (5, 19, 32, 65):
        return "PERMISSION_DENIED"
    if number in (errno.ENOSPC, getattr(errno, "EDQUOT", -1)) or win in (39, 112):
        return "INSUFFICIENT_STORAGE"
    if (isinstance(error, NotImplementedError) or win in (1, 50)
            or number in (getattr(errno, "ENOTSUP", -1), getattr(errno, "EOPNOTSUPP", -1), errno.ENOSYS, errno.EXDEV)):
        return "STORAGE_UNSUPPORTED"
    return "DESTINATION_UNAVAILABLE"


def _failure(reply: Reply) -> ConnektError:
    reason = str(reply.get("reason") or "File transfer failed")
    if reply.get("status") == "failed" and reason in _STORAGE_CODES:
        return ConnektError(reason, reason)
    code = {"rejected": "STREAM_REJECTED", "cancelled": "STREAM_CANCELLED"}.get(
        reply.get("status"), "QUEUE_FULL" if reason == "QUEUE_FULL" else "HANDLER_ERROR"
    )
    return ConnektError(code, reason)


def _transport_group(transport: Optional[str]) -> str:
    if transport in ("adb", "aoa", "usbmux"):
        return "usb"
    if transport == "lan":
        return "lan"
    return "single"


def _resolve_peer_transport_group(connection: ControlConnection, peer_id: str) -> str:
    for peer in connection.peers:
        if peer.peer_id == peer_id:
            active: Optional[str] = None
            if isinstance(peer.connection, dict):
                raw_active = peer.connection.get("active")
                if isinstance(raw_active, str) and raw_active:
                    active = raw_active
            if not active and peer.active_transport:
                active = peer.active_transport
            if not active and peer.transports:
                active = peer.transports[0]
            return _transport_group(active)
    return "single"


def _truncate_utf8(text: str, max_bytes: int) -> str:
    if max_bytes <= 0:
        return ""
    raw = text.encode("utf-8")
    if len(raw) <= max_bytes:
        return text
    return raw[:max_bytes].decode("utf-8", errors="ignore")


def _collision_candidate(name: str, index: int) -> str:
    if index == 0:
        return name
    marker = f" ({index})"
    stem, ext = os.path.splitext(name)
    candidate = f"{stem}{marker}{ext}"
    if len(candidate.encode("utf-8")) <= 255 and _valid_name(candidate):
        return candidate
    marker_bytes = len(marker.encode("utf-8"))
    ext_bytes = len(ext.encode("utf-8"))
    max_stem_bytes = 255 - marker_bytes - ext_bytes
    if max_stem_bytes > 0:
        trimmed_stem = _truncate_utf8(stem, max_stem_bytes)
        if trimmed_stem.strip():
            candidate = f"{trimmed_stem}{marker}{ext}"
            if len(candidate.encode("utf-8")) <= 255 and _valid_name(candidate):
                return candidate
    base = _truncate_utf8(name, 255 - marker_bytes)
    if base.strip():
        candidate = f"{base}{marker}"
        if len(candidate.encode("utf-8")) <= 255 and _valid_name(candidate):
            return candidate
    return f"file{marker}"


class _Send:
    def __init__(self, connection: ControlConnection, raw_channel: str, channel: ConnektChannel,
                 peer: str, source: Path, file_id: str, name: str,
                 mime: Optional[str], meta: Dict[str, str], timeout_ms: int,
                 on_progress: Optional[Callable[[FileProgress], None]],
                 cancel_event: Optional[threading.Event],
                 max_bytes_per_sec: Optional[int] = None) -> None:
        self.connection = connection
        self.raw_channel = raw_channel
        self.channel, self.peer, self.source = channel, peer, source
        self.id, self.name, self.mime, self.meta = file_id, name, mime, meta
        self.timeout_ms, self.on_progress = timeout_ms, on_progress
        self.max_bytes_per_sec = max_bytes_per_sec
        self.group_cancel = cancel_event
        self.cancel = threading.Event()
        self.attempt = uuid4().hex
        self.offered = False
        self.started_at = time.monotonic()
        self._last_progress_stage: Optional[str] = None
        self._last_progress_at: float = 0.0
        self._last_progress_bytes: int = -1
        self._first_chunk_emitted = False
        self.future: Future = Future()

    def report(self, stage: str, sent: int, size: Optional[int]) -> None:
        if not self.on_progress:
            return
        now = time.monotonic()
        stage_changed = stage != self._last_progress_stage
        first_chunk = stage == "sending" and sent > 0 and not self._first_chunk_emitted
        completed = stage == "sending" and size is not None and sent >= size and sent != self._last_progress_bytes
        if not (stage_changed or first_chunk or completed or (now - self._last_progress_at) >= _PROGRESS_INTERVAL):
            return
        self._last_progress_stage = stage
        self._last_progress_at = now
        self._last_progress_bytes = sent
        if stage == "sending" and sent > 0:
            self._first_chunk_emitted = True
        elapsed = max(0.001, now - self.started_at)
        bps = int(round(sent / elapsed)) if sent > 0 else 0
        grp = _resolve_peer_transport_group(self.connection, self.peer)
        by_path = {grp: PathTransferStats(sent, bps)} if sent > 0 else {}
        segs = [FileSegment(0, sent, grp, "done")] if sent > 0 else []
        cancel_fn = self.cancel.set if stage in ("queued", "sending") else None
        # A failed observer must not turn a confirmed save into a failed transfer.
        with suppress(Exception):
            self.on_progress(FileProgress(
                self.peer, stage, sent, size,
                resumed_bytes=0, by_path=by_path, segments=segs, _cancel=cancel_fn,
            ))

    def cancelled(self) -> bool:
        return self.cancel.is_set() or (self.group_cancel is not None and self.group_cancel.is_set())

    def _wait_cancel(self, seconds: float) -> bool:
        if self.cancelled():
            return True
        if self.group_cancel is None:
            return self.cancel.wait(seconds)
        deadline = time.monotonic() + seconds
        while True:
            if self.cancelled():
                return True
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return False
            if self.cancel.wait(min(0.01, remaining)):
                return True

    def check(self) -> None:
        if self.cancelled():
            raise ConnektError("STREAM_CANCELLED", "File transfer cancelled")

    def request(self, op: str, timeout: Optional[int] = None, **fields: Any) -> Reply:
        payload = _compact_json({"op": op, "id": self.id, "attempt": self.attempt, **fields})
        try:
            if len(payload.encode("utf-8")) > _MAX_REQUEST_BYTES:
                raise ConnektError("INVALID_REQUEST", "File request exceeds 16 KiB")
        except UnicodeEncodeError as exc:
            raise ConnektError("INVALID_REQUEST", "Invalid Unicode in file request") from exc
        if op == "offer":
            self.offered = True
        reply = self.channel.request_to(self.peer, payload, timeout_ms=timeout or self.timeout_ms).json()
        if not isinstance(reply, dict):
            raise ConnektError("INVALID_REQUEST", "Invalid file response")
        return reply

    def run(self) -> FileReceipt:
        self.check()
        self.started_at = time.monotonic()
        info = self.source.stat()
        if not stat.S_ISREG(info.st_mode):
            raise ConnektError("INVALID_REQUEST", "Expected a regular file")
        size = info.st_size

        if self.connection._can_use_native_file_send():
            native_progressed = False

            def _on_native_progress(progress: FileProgress) -> None:
                nonlocal native_progressed
                if progress.stage != "queued":
                    native_progressed = True
                if self.on_progress is not None:
                    self.on_progress(progress)

            try:
                return self.connection.send_file_native(
                    self.peer,
                    self.raw_channel,
                    self.source,
                    id=self.id,
                    name=self.name,
                    mime=self.mime,
                    meta=self.meta,
                    timeout_ms=self.timeout_ms,
                    max_bytes_per_sec=self.max_bytes_per_sec,
                    on_progress=_on_native_progress,
                    cancel_event=self.cancel,
                    secondary_cancel=self.group_cancel,
                )
            except ConnektError as exc:
                if not native_progressed and exc.code in ("INVALID_REQUEST", "FORBIDDEN") and not self.connection._can_use_native_file_send():
                    pass
                else:
                    raise

        def check_source(current: os.stat_result) -> None:
            if (not os.path.samestat(info, current) or current.st_size != size
                    or current.st_mtime_ns != info.st_mtime_ns):
                raise ConnektError("HANDLER_ERROR", "File changed during transfer")

        stream = None
        committing = False
        try:
            queue_deadline = time.monotonic() + 10 * self.timeout_ms / 1000
            while True:
                self.check()
                remaining = queue_deadline - time.monotonic()
                if remaining <= 0:
                    raise ConnektError("TIMEOUT", "Receiver file queue did not admit the offer")
                offer = self.request("offer", timeout=max(1, min(self.timeout_ms, int(remaining * 1000))),
                                     name=self.name, size=size, mime=self.mime, meta=self.meta)
                if offer.get("status") != "queued":
                    break
                self._wait_cancel(max(0, min(0.1, queue_deadline - time.monotonic())))
            window = offer.get("window")
            if offer.get("status") != "accepted" or not _valid_count(window) or not window:
                raise _failure(offer)
            window = min(window, _WINDOW)
            self.check()
            with self.source.open("rb", buffering=0) as handle:
                # The source may have been replaced while waiting for acceptance.
                check_source(os.fstat(handle.fileno()))
                stream = self.channel.open_stream(
                    self.peer, {"file": "1", "id": self.id, "attempt": self.attempt}
                )
                sha = hashlib.sha256()
                sent = written = 0
                self.started_at = time.monotonic()
                self.report("sending", sent, size)
                while sent < size:
                    self.check()
                    available = window - (sent - written)
                    if not available:
                        written = self.progress(written, sent)
                        continue
                    data = handle.read(min(DEFAULT_STREAM_CHUNK_SIZE, size - sent, available))
                    if not data:
                        raise ConnektError("HANDLER_ERROR", "Source file truncated")
                    try:
                        stream.write(data)
                    except ConnektError as exc:
                        # The stream may close on a write failure before our next progress check.
                        if exc.message in _STORAGE_CODES:
                            raise ConnektError(exc.message, exc.message) from exc
                        if exc.code == "STREAM_CANCELLED" and not self.cancelled():
                            reply = {}
                            with suppress(Exception):
                                reply = self.request("progress", timeout=min(2000, self.timeout_ms))
                            if reply.get("status") == "failed" and _failure(reply).code in _STORAGE_CODES:
                                raise _failure(reply) from exc
                        raise
                    sha.update(data)
                    sent += len(data)
                    if self.max_bytes_per_sec and self.max_bytes_per_sec > 0:
                        expected = sent / self.max_bytes_per_sec
                        delay = expected - (time.monotonic() - self.started_at)
                        if delay > 0:
                            self._wait_cancel(delay)
                    self.report("sending", sent, size)
                if handle.read(1):
                    raise ConnektError("HANDLER_ERROR", "Source grew during transfer")
                check_source(self.source.stat())
            self.check()
            stream.close()
            self.report("confirming", sent, size)
            self.check()
            committing = True
            receipt = self.confirm(size, sha.hexdigest())
            self.report("saved", sent, size)
            return receipt
        except Exception:
            if stream is not None:
                with suppress(Exception):
                    stream.abort("File transfer stopped")
            if self.offered and not committing:
                with suppress(Exception):
                    self.request("cancel", timeout=1000)
            raise

    def progress(self, previous: int, sent: int) -> int:
        deadline = time.monotonic() + self.timeout_ms / 1000
        while time.monotonic() < deadline:
            self.check()
            reply = self.request("progress")
            count = reply.get("bytes")
            if reply.get("status") != "receiving" or not _valid_count(count) or not previous <= count <= sent:
                raise _failure(reply)
            if count > previous:
                return count
            self._wait_cancel(0.01)
        raise ConnektError("TIMEOUT", "File receiver stopped writing")

    def confirm(self, size: int, digest: str) -> FileReceipt:
        deadline = time.monotonic() + self.timeout_ms / 1000
        written = 0
        poll_delay = 0.001
        while time.monotonic() < deadline and not self.cancelled():
            try:
                remaining = max(1, int((deadline - time.monotonic()) * 1000))
                reply = self.request("commit", timeout=min(2000, remaining), size=size, sha256=digest)
            except ConnektError as exc:
                if exc.code != "TIMEOUT":
                    break
                self._wait_cancel(0.02)
                continue
            except (OSError, ValueError):
                break
            status = reply.get("status")
            if status == "saved" and reply.get("id") == self.id and _valid_name(reply.get("name")) \
                    and _valid_count(reply.get("size")) and reply["size"] == size and reply.get("sha256") == digest:
                return FileReceipt(self.id, reply["name"], size, digest)
            if status in ("failed", "rejected", "cancelled"):
                raise _failure(reply)
            count = reply.get("bytes")
            if status != "receiving" or not _valid_count(count) or not written <= count <= size:
                break
            if count > written:
                written = count
                deadline = time.monotonic() + self.timeout_ms / 1000
            self._wait_cancel(poll_delay)
            poll_delay = min(0.02, poll_delay * 2)
        raise ConnektError("CONFIRMATION_UNKNOWN", f"Could not confirm file {self.id}")


class FileCoordinator:
    """Shared limits across all channels of one Hub connection."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.pending: List[_Send] = []
        self.sending: Dict[str, _Send] = {}
        self.receiving: Dict[str, IncomingFile] = {}
        self.inboxes: Dict[str, _Inbox] = {}

    def _pump(self) -> None:
        for job in list(self.pending):
            if job.cancelled():
                self.pending.remove(job)
                job.future.set_exception(ConnektError("STREAM_CANCELLED", "File cancelled while queued"))
            elif len(self.sending) < 4 and job.peer not in self.sending:
                self.pending.remove(job)
                self.sending[job.peer] = job
                threading.Thread(target=self._run, args=(job,), name="connekt-file-send", daemon=True).start()

    def _run(self, job: _Send) -> None:
        try:
            job.future.set_result(job.run())
        except ConnektError as exc:
            job.future.set_exception(exc)
        except Exception as exc:
            job.future.set_exception(ConnektError("HANDLER_ERROR", f"Cannot send file: {exc}"))
        finally:
            with self.lock:
                del self.sending[job.peer]
                self._pump()

    @overload
    def send(
        self, connection: ControlConnection, channel: str, targets: str, source: PathInput,
        *, id: Optional[str] = None, name: Optional[str] = None, mime: Optional[str] = None,
        meta: Optional[Dict[str, str]] = None,
        on_progress: Optional[Callable[[FileProgress], None]] = None,
        timeout_ms: int = 30_000, cancel_event: Optional[threading.Event] = None,
        max_bytes_per_sec: Optional[int] = None,
    ) -> FileReceipt: ...

    @overload
    def send(
        self, connection: ControlConnection, channel: str, targets: Sequence[str], source: PathInput,
        *, id: Optional[str] = None, name: Optional[str] = None, mime: Optional[str] = None,
        meta: Optional[Dict[str, str]] = None,
        on_progress: Optional[Callable[[FileProgress], None]] = None,
        timeout_ms: int = 30_000, cancel_event: Optional[threading.Event] = None,
        max_bytes_per_sec: Optional[int] = None,
    ) -> List[FileResult]: ...

    def send(self, connection: ControlConnection, channel: str, targets: TargetInput, source: PathInput,
             *, id: Optional[str] = None, name: Optional[str] = None, mime: Optional[str] = None,
             meta: Optional[Dict[str, str]] = None,
             on_progress: Optional[Callable[[FileProgress], None]] = None,
             timeout_ms: int = 30_000, cancel_event: Optional[threading.Event] = None,
             max_bytes_per_sec: Optional[int] = None) -> Union[FileReceipt, List[FileResult]]:
        path, file_id, display, metadata = _validate_send_options(
            channel, source, id=id, name=name, mime=mime, meta=meta,
            timeout_ms=timeout_ms, max_bytes_per_sec=max_bytes_per_sec,
        )
        single = isinstance(targets, str)
        peers = [targets] if single else list(targets)
        if (not peers
                or any(not isinstance(p, str) or not p.strip() or p.strip() in (Target.PC, Target.ALL) for p in peers)):
            raise ConnektError("INVALID_REQUEST", "Invalid file options or destinations")
        wire = connection.channel(_PREFIX + channel)
        jobs = [_Send(connection, channel, wire, p, path, file_id, display, mime, metadata,
                      timeout_ms, on_progress, cancel_event, max_bytes_per_sec=max_bytes_per_sec)
                for p in dict.fromkeys(peers)]
        for job in jobs:
            job.report("queued", 0, None)
        with self.lock:
            for job in jobs:
                if len(self.pending) >= 64:
                    job.future.set_exception(ConnektError("QUEUE_FULL", "File queue is full"))
                else:
                    self.pending.append(job)
                    self._pump()
        waiting = [job.future for job in jobs if not job.future.done()]
        while waiting:
            _, waiting = wait(waiting, timeout=0.02)
            if any(job.cancelled() for job in jobs if not job.future.done()):
                with self.lock:
                    self._pump()
        if single:
            return jobs[0].future.result()
        results = []
        for job in jobs:
            try:
                results.append(FileResult(job.peer, "saved", job.future.result()))
            except ConnektError as exc:
                status = {"STREAM_REJECTED": "rejected", "STREAM_CANCELLED": "cancelled",
                          "CONFIRMATION_UNKNOWN": "unconfirmed"}.get(exc.code, "failed")
                results.append(FileResult(job.peer, status, error=exc))
        return results

    def close(self) -> None:
        with self.lock:
            for job in [*self.pending, *self.sending.values()]:
                job.cancel.set()
            self._pump()
            receiving = list(self.receiving.values())
        for file in receiving:
            file._cancel()
        with self.lock:
            for inbox in self.inboxes.values():
                inbox.recent.clear()


class _Destination:
    """Create a private sibling and publish without replacing an existing name."""

    def __init__(self, directory: PathInput, name: str, rename: bool) -> None:
        self.directory = Path(directory)
        self.directory.mkdir(parents=True, exist_ok=True)
        if self.directory.is_symlink():
            raise OSError("Refusing a symlink destination")
        if not rename:
            target = self.directory / name
            if os.path.lexists(target):
                raise FileExistsError(errno.EEXIST, "Destination already exists", str(target))
        self.name, self.rename = name, rename
        self.temp = f".connekt-{uuid4().hex}.part"
        self.fd = None
        if os.name == "nt":
            self.handle = (self.directory / self.temp).open("xb", buffering=0)
        else:
            self.fd = os.open(self.directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            try:
                file_fd = os.open(self.temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                                  0o600, dir_fd=self.fd)
                self.handle = os.fdopen(file_fd, "wb", buffering=0)
            except Exception:
                os.close(self.fd)
                self.fd = None
                raise

    def _rename_exclusive(self, candidate: str) -> None:
        # Both names are relative to the already-open destination directory.
        # Neither API can overwrite an entry another process just created.
        import ctypes
        libc = ctypes.CDLL(None, use_errno=True)
        if sys.platform == "darwin":
            rename = getattr(libc, "renameatx_np", None)
            exclusive = 4  # RENAME_EXCL
        elif sys.platform.startswith("linux"):
            rename = getattr(libc, "renameat2", None)
            exclusive = 1  # RENAME_NOREPLACE
        else:
            rename = None
        if rename is None:
            raise ConnektError("STORAGE_UNSUPPORTED", "This destination cannot publish files atomically")
        rename.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
        if rename(self.fd, os.fsencode(self.temp), self.fd, os.fsencode(candidate), exclusive):
            code = ctypes.get_errno()
            if code in _LINK_UNSUPPORTED_ERRNOS or code == errno.EINVAL:
                raise ConnektError("STORAGE_UNSUPPORTED", "This destination cannot publish files atomically")
            raise OSError(code, os.strerror(code), candidate)

    def publish(self) -> str:
        os.fsync(self.handle.fileno())
        self.handle.close()
        link_unsupported = False
        for index in range(1000 if self.rename else 1):
            candidate = _collision_candidate(self.name, index)
            try:
                if os.name == "nt":
                    # Windows rename fails if the destination already exists.
                    os.rename(self.directory / self.temp, self.directory / candidate)
                elif link_unsupported:
                    self._rename_exclusive(candidate)
                else:
                    try:
                        os.link(self.temp, candidate, src_dir_fd=self.fd, dst_dir_fd=self.fd, follow_symlinks=False)
                    except FileExistsError:
                        raise
                    except OSError as exc:
                        if exc.errno in _LINK_UNSUPPORTED_ERRNOS:
                            link_unsupported = True
                            self._rename_exclusive(candidate)
                        else:
                            raise
                return candidate
            except FileExistsError:
                continue
        raise FileExistsError("Destination already exists")

    def cleanup(self) -> None:
        with suppress(OSError):
            self.handle.close()
        with suppress(OSError):
            if os.name == "nt":
                (self.directory / self.temp).unlink()
            elif self.fd is not None:
                os.unlink(self.temp, dir_fd=self.fd)
        if self.fd is not None:
            fd = self.fd
            self.fd = None
            with suppress(OSError):
                os.close(fd)


class IncomingFile:
    """An invitation to receive one file. Decide once in the on_file handler."""

    def __init__(self, inbox: "_Inbox", src: str, offer: Reply) -> None:
        self.src, self.id = src, offer["id"]
        self.name, self.size, self.mime = offer["name"], offer.get("size"), offer.get("mime")
        self.meta: Dict[str, str] = dict(offer.get("meta", {}))
        self._key = (self.src, self.id, offer["attempt"])
        self._inbox = inbox
        self._lock = threading.RLock()
        self._decision = threading.Event()
        self._done = threading.Event()
        self._result: Optional[Reply] = None
        self._sink: Optional[_Destination] = None
        self._stream: Optional[InboundStream] = None
        self._written = 0
        self._granted = _WINDOW
        self._max_bytes = self.size
        self._sha = hashlib.sha256()
        self._eof = False
        self._committing = False
        self._last = time.monotonic()
        self._started_at = time.monotonic()
        self._on_progress: Optional[Callable[[FileProgress], None]] = None
        self._last_progress_stage: Optional[str] = None
        self._last_progress_at: float = 0.0
        self._last_progress_bytes: int = -1
        self._first_chunk_emitted = False

    def _emit_progress(self, stage: str, *, force: bool = False) -> None:
        with self._lock:
            cb = self._on_progress
            if cb is None:
                return
            now = time.monotonic()
            written = self._written
            stage_changed = stage != self._last_progress_stage
            first_chunk = stage == "sending" and written > 0 and not self._first_chunk_emitted
            completed = (
                stage == "sending"
                and self.size is not None
                and written >= self.size
                and written != self._last_progress_bytes
            )
            if not (force or stage_changed or first_chunk or completed or (now - self._last_progress_at) >= _PROGRESS_INTERVAL):
                return
            self._last_progress_stage = stage
            self._last_progress_at = now
            self._last_progress_bytes = written
            if stage == "sending" and written > 0:
                self._first_chunk_emitted = True
            elapsed = max(0.001, now - self._started_at)
            bps = int(round(written / elapsed)) if written > 0 else 0
            grp = (self._stream.meta.get("_mp_group") if self._stream else None) or "single"
            by_path = {grp: PathTransferStats(written, bps)} if written > 0 else {}
            segs = [FileSegment(0, written, grp, "done")] if written > 0 else []
            cancel_fn = self._cancel if stage in ("queued", "sending") and not self._committing else None
            progress = FileProgress(
                self.src, stage, written, self.size,
                resumed_bytes=0, by_path=by_path, segments=segs, _cancel=cancel_fn,
            )
        with suppress(Exception):
            cb(progress)

    def reject(self, reason: str = "Rejected") -> None:
        with self._lock:
            if not self._decision.is_set():
                self._finish({"status": "rejected", "reason": str(reason)})

    def save_to(self, directory: PathInput, *, name: Optional[str] = None,
                max_bytes: Optional[int] = None,
                on_progress: Optional[Callable[[FileProgress], None]] = None) -> FileReceipt:
        """Accept once the temporary file is ready. Return only after verified save."""
        with self._lock:
            if self._decision.is_set():
                raise ConnektError("INVALID_REQUEST", "File offer already decided")
            if (name is not None and not _valid_name(name)) or (max_bytes is not None and
                    (not _valid_count(max_bytes) or (self.size is not None and self.size > max_bytes))):
                self.reject("Invalid local name or file too large")
                raise ConnektError("STREAM_REJECTED", "Invalid local name or file too large")
            if max_bytes is not None:
                self._max_bytes = min(max_bytes, self.size) if self.size is not None else max_bytes
            self._on_progress = on_progress
            now = time.monotonic()
            self._started_at = now
            self._last = now
            try:
                self._sink = _Destination(directory, self.name if name is None else name, name is None)
            except Exception as exc:
                reply = self._finish({"status": "failed", "reason": _storage_code(exc)})
                raise _failure(reply) from exc
            self._last = time.monotonic()
        self._emit_progress("sending")
        with self._lock:
            self._decision.set()
        while not self._done.wait(1.0):
            if time.monotonic() - self._last >= _IDLE:
                self._cancel()
        result = self._result
        if result["status"] != "saved":
            raise _failure(result)
        return FileReceipt(self.id, result["name"], result["size"], result["sha256"])

    def _offer(self, handler: Callable[["IncomingFile"], None]) -> Reply:
        def invoke() -> None:
            try:
                handler(self)
                self.reject("File not accepted")
            except Exception:
                self.reject("Could not accept file")

        threading.Thread(target=invoke, name="connekt-file-offer", daemon=True).start()
        if not self._decision.wait(_IDLE):
            self.reject("Offer timed out")
        return self._result or {"status": "accepted", "window": _WINDOW}

    def _finish(self, reply: Reply) -> Reply:
        if self._result is not None:
            return self._result
        self._result = reply
        if self._sink is not None:
            self._sink.cleanup()
            self._sink = None
        if self._stream is not None and not self._stream.is_finished:
            reason = reply.get("reason")
            self._stream.cancel(reason if reason in _STORAGE_CODES else "File transfer stopped")
        self._stream = None
        self._inbox.complete(self)
        self._decision.set()
        self._done.set()
        return reply

    def _cancel(self) -> Reply:
        with self._lock:
            if self._committing:
                return self._result or {"status": "unknown"}
            return self._finish({"status": "cancelled"})

    def _receive(self, stream: InboundStream) -> None:
        with self._lock:
            if self._stream is not None or self._sink is None:
                stream.reject("Unaccepted or duplicate file stream")
                return
            self._stream = stream
        try:
            for chunk in stream:
                with self._lock:
                    if self._done.is_set():
                        return
                    next_size = self._written + len(chunk)
                    if (len(chunk) > DEFAULT_STREAM_CHUNK_SIZE or next_size > self._granted
                            or (self._max_bytes is not None and next_size > self._max_bytes)):
                        raise ValueError("File or chunk too large")
                    try:
                        if self._sink.handle.write(chunk.bytes) != len(chunk):
                            raise OSError("Short file write")
                    except OSError as exc:
                        self._finish({"status": "failed", "reason": _storage_code(exc)})
                        return
                    self._sha.update(chunk.bytes)
                    self._written += len(chunk)
                    self._last = time.monotonic()
                self._emit_progress("sending")
            emit_eof = False
            with self._lock:
                if self.size is not None and self._written != self.size:
                    raise ValueError("Truncated file")
                self._eof = True
                if self.size is None and self._written > 0 and self._written != self._last_progress_bytes:
                    emit_eof = True
            if emit_eof:
                self._emit_progress("sending", force=True)
        except Exception:
            with self._lock:
                self._finish({"status": "failed", "reason": "File write failed or stream interrupted"})

    def _respond(self, message: Reply) -> Reply:
        with self._lock:
            if self._result is not None:
                return _replay(self._result, message)
            op = message["op"]
            if op == "cancel":
                return self._cancel()
            if op == "offer":
                offer_size = message.get("size")
                offer_meta = message.get("meta", {})
                if (message.get("name") != self.name
                        or type(offer_size) is not type(self.size) or offer_size != self.size
                        or message.get("mime") != self.mime
                        or not isinstance(offer_meta, dict) or offer_meta != self.meta):
                    return {"status": "failed", "reason": "Conflicting offer"}
                return {"status": "accepted", "window": _WINDOW} if self._sink else {"status": "queued"}
            if op == "progress" or (op == "commit" and (not self._eof or self._committing)):
                self._last = time.monotonic()
                self._granted = self._written + _WINDOW
                return {"status": "receiving", "bytes": self._written}
            if op != "commit":
                return {"status": "unknown"}
            digest = self._sha.hexdigest()
            if (not _valid_count(message.get("size")) or message["size"] != self._written
                    or message.get("sha256") != digest):
                return self._finish({"status": "failed", "reason": "File length or hash mismatch"})
            if self._sink is None:
                return self._result or {"status": "failed", "reason": "Destination unavailable"}
            self._committing = True
            self._last = time.monotonic()
            sink = self._sink
            written = self._written
        self._emit_progress("confirming")
        try:
            name = sink.publish()
        except (OSError, NotImplementedError) as exc:
            with self._lock:
                self._committing = False
                return self._finish({"status": "failed", "reason": _storage_code(exc)})
        with self._lock:
            reply = self._finish({"status": "saved", "id": self.id, "name": name,
                                  "size": written, "sha256": digest})
        self._emit_progress("saved")
        return reply


class _NativeIncomingFile(IncomingFile):
    """An offer handled by the local Hub's file receiver."""
    def __init__(self, offer: Reply, pending: Any, send: Callable[..., None]) -> None:
        self.src, self.id, self.name = offer["src"], offer["id"], offer["name"]
        self.size, self.mime = offer.get("size"), offer.get("mime")
        self.meta = dict(offer.get("meta", {}))
        self._pending = pending
        self._send = send
        self._lock = threading.Lock()
        self._decided = False

    def reject(self, reason: str = "Rejected") -> None:
        with self._lock:
            if not self._decided:
                self._decided = True
                self._send("file_decide", reason=str(reason))

    def save_to(self, directory: PathInput, *, name: Optional[str] = None,
                max_bytes: Optional[int] = None,
                on_progress: Optional[Callable[[FileProgress], None]] = None) -> FileReceipt:
        with self._lock:
            if self._decided:
                raise ConnektError("INVALID_REQUEST", "File offer already decided")
            path = os.fspath(directory)
            if (not isinstance(path, str) or not path or (name is not None and not _valid_name(name))
                    or (max_bytes is not None and (not _valid_count(max_bytes)
                        or (self.size is not None and self.size > max_bytes)))):
                self._decided = True
                self._send("file_decide", reason="Invalid destination or file too large")
                raise ConnektError("STREAM_REJECTED", "Invalid destination or file too large")
            self._decided = True
            self._pending.on_progress = on_progress
            self._send("file_decide", directory=os.path.abspath(path), name=name, max_bytes=max_bytes,
                       progress=on_progress is not None)
        self._pending.event.wait()
        if self._pending.error is not None:
            raise self._pending.error
        return self._pending.result


def _replay(reply: Reply, message: Reply) -> Reply:
    if message["op"] == "commit" and reply["status"] == "saved" and (
            not _valid_count(message.get("size")) or message["size"] != reply["size"]
            or message.get("sha256") != reply["sha256"]):
        return {"status": "failed", "reason": "Different commit for saved file"}
    return reply


class _Inbox:
    def __init__(self, coordinator: FileCoordinator, handler: Callable[[IncomingFile], None]) -> None:
        self.coordinator, self.handler = coordinator, handler
        self.active: Dict[tuple, IncomingFile] = {}
        self.recent: Dict[tuple, tuple] = {}
        self.stopped = False

    def request(self, request: IncomingRequest) -> str:
        if len(request.payload) > _MAX_REQUEST_BYTES:
            return json.dumps({"status": "failed", "reason": "File request too large"})
        return json.dumps(self.respond(request.src, request.payload.json()))

    def respond(self, src: str, message: Reply) -> Reply:
        if not src or not isinstance(message, dict) or any(
                not _valid_id(message.get(k)) for k in ("op", "id", "attempt")):
            return {"status": "failed", "reason": "Invalid file command"}
        key = (src, message["id"], message["attempt"])
        with self.coordinator.lock:
            now = time.monotonic()
            recent = self.recent.get(key)
            if recent and now - recent[0] < _RECEIPT_TTL:
                return _replay(recent[1], message)
            entry = self.active.get(key)
            if entry is None:
                if message["op"] != "offer" or self.stopped:
                    return {"status": "unknown"}
                # One inbox per channel. A new attempt after a lost receipt
                # must not publish a second copy while the original is known.
                if any(peer == src and file_id == message["id"] and result["status"] == "saved"
                       and now - saved_at < _RECEIPT_TTL
                       for (peer, file_id, _), (saved_at, result) in self.recent.items()):
                    return {"status": "rejected", "reason": "File ID already saved"}
                if (not _valid_name(message.get("name")) or not _valid_meta(message.get("meta", {}))
                        or (message.get("size") is not None and not _valid_count(message["size"]))
                        or (message.get("mime") is not None and not isinstance(message["mime"], str))):
                    return {"status": "rejected", "reason": "Invalid file offer"}
                receiving = self.coordinator.receiving
                if src in receiving or len(receiving) >= 4:
                    return {"status": "queued"}
                incoming = IncomingFile(self, src, message)
                self.active[key] = receiving[src] = incoming
        if entry is not None:
            return entry._respond(message)
        return incoming._offer(self.handler)

    def receive(self, stream: InboundStream) -> None:
        meta = stream.meta
        with self.coordinator.lock:
            entry = self.active.get((stream.src, meta.get("id"), meta.get("attempt")))
        if not entry or meta.get("file") != "1":
            stream.reject("Unknown file offer")
            return
        entry._receive(stream)

    def complete(self, file: IncomingFile) -> None:
        with self.coordinator.lock:
            self.active.pop(file._key, None)
            self.coordinator.receiving.pop(file.src, None)
            self.recent[file._key] = (time.monotonic(), file._result)
            if len(self.recent) > 128:
                self.recent.pop(next(iter(self.recent)))

    def stop(self) -> None:
        with self.coordinator.lock:
            self.stopped = True
            pending = list(self.active.values())
        for file in pending:
            file._cancel()


def on_file(connection: ControlConnection, name: str, handler: Callable[[IncomingFile], None]) -> Subscription:
    if not name.strip() or name.startswith(_PREFIX):
        raise ConnektError("INVALID_REQUEST", "Invalid file channel")
    coordinator = connection._files
    inbox = _Inbox(coordinator, handler)
    with coordinator.lock:
        if name in coordinator.inboxes:
            raise ConnektError("INVALID_REQUEST", "File receiver already registered")
        coordinator.inboxes[name] = inbox
    channel = connection.channel(_PREFIX + name)
    stream = None
    try:
        stream = connection._on_stream(_PREFIX + name, inbox.receive, native_file_handler=handler)
        request = channel.on_request(inbox.request)
    except Exception:
        with coordinator.lock:
            coordinator.inboxes.pop(name, None)
        if stream is not None:
            stream.cancel()
        raise

    def cancel() -> None:
        request.cancel()
        stream.cancel()
        inbox.stop()
        with coordinator.lock:
            coordinator.inboxes.pop(name, None)

    return Subscription(cancel)
