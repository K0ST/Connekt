"""Control connection and channel operations for the local Hub."""

import base64
from collections import deque
from contextlib import suppress
import json
import logging
import os
import socket
import struct
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Callable, ClassVar, Deque, Dict, Iterator, List, Optional, Sequence, Tuple, Union, overload

from ._ws import OPCODE_BINARY, OPCODE_TEXT, SimpleWebSocket, WebSocketUpgradeError

if TYPE_CHECKING:
    from ._files import FileProgress, FileReceipt, FileResult, IncomingFile, PathInput

_logger = logging.getLogger(__name__)


class Target:
    """Well-known routing destinations."""

    PC: str = "pc"
    ALL: str = "*"


TargetInput = Union[str, Sequence[str]]


class _JsonMethodDescriptor:
    """Supports `Payload.json(value)` on the class and `payload.json()` on instances."""

    @overload
    def __get__(self, instance: None, owner: type) -> Callable[[Any], "Payload"]: ...

    @overload
    def __get__(self, instance: "Payload", owner: type) -> Callable[[], Any]: ...

    def __get__(
        self,
        instance: Optional["Payload"],
        owner: Optional[type] = None,
    ) -> Callable[..., Any]:
        if instance is None:
            cls = owner or Payload

            def encode(value: Any) -> "Payload":
                encoded = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
                return cls.of(encoded)

            return encode

        def decode() -> Any:
            return json.loads(instance.text)

        return decode


class Payload:
    """Unified immutable data carrier wrapping raw bytes with UTF-8 and JSON helpers."""

    EMPTY: ClassVar["Payload"]

    def __init__(self, data: bytes, encoding: str = "base64", text: Optional[str] = None) -> None:
        self._bytes = data
        self._encoding = encoding
        self._text = text

    @property
    def bytes(self) -> bytes:
        return self._bytes

    @property
    def encoding(self) -> str:
        return self._encoding

    @property
    def text(self) -> str:
        if self._text is None:
            self._text = self._bytes.decode("utf-8", errors="replace")
        return self._text

    json = _JsonMethodDescriptor()

    def __len__(self) -> int:
        return len(self._bytes)

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Payload) and self._bytes == other._bytes

    def __repr__(self) -> str:
        return f"Payload(size={len(self._bytes)}, encoding={self._encoding!r})"

    @classmethod
    def of(cls, value: "PayloadInput") -> "Payload":
        if isinstance(value, Payload):
            return value
        if isinstance(value, str):
            return cls(value.encode("utf-8"), encoding="utf8", text=value)
        return cls(value, encoding="base64")


Payload.EMPTY = Payload(b"", encoding="utf8", text="")

PayloadInput = Union[str, bytes, Payload]


class ConnektError(Exception):
    """Error raised when a Hub or Client operation fails."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"[{code}] {message}")
        self.code = code
        self.message = message


@dataclass
class PeerInfo:
    peer_id: str
    device_id: str
    serial: Optional[str]
    package_name: str
    app_name: str
    process_name: str
    pid: int
    platform: str
    model: str
    manufacturer: str
    os_version: str
    sdk_version: str
    transports: List[str]
    active_transport: str
    connected_at_ms: int
    connection: Optional[Dict[str, Any]] = None

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "PeerInfo":
        return cls(
            peer_id=data["peer_id"],
            device_id=data.get("device_id", ""),
            serial=data.get("serial"),
            package_name=data.get("package_name", ""),
            app_name=data.get("app_name", ""),
            process_name=data.get("process_name", ""),
            pid=int(data.get("pid", 0)),
            platform=data.get("platform", "android"),
            model=data.get("model", ""),
            manufacturer=data.get("manufacturer", ""),
            os_version=data.get("os_version", ""),
            sdk_version=data.get("sdk_version", ""),
            transports=list(data.get("transports", [])),
            active_transport=data.get("active_transport", "adb"),
            connected_at_ms=int(data.get("connected_at_ms", 0)),
            connection=data.get("connection"),
        )


@dataclass
class IncomingMessage:
    src: str
    dst: str
    channel: str
    payload: Payload
    ts_ms: int

    @property
    def text(self) -> str:
        return self.payload.text

    @property
    def bytes(self) -> bytes:
        return self.payload.bytes


@dataclass
class IncomingRequest:
    """A request handler can wait on cancelled when its connection closes."""

    req_id: int
    src: str
    channel: str
    payload: Payload
    ts_ms: int
    cancelled: threading.Event = field(default_factory=threading.Event, repr=False, compare=False)

    @property
    def text(self) -> str:
        return self.payload.text

    @property
    def bytes(self) -> bytes:
        return self.payload.bytes


class Subscription:
    """Cancellable subscription handle supporting `with` blocks."""

    def __init__(self, cancel_fn: Callable[[], None]) -> None:
        self._cancel_fn = cancel_fn
        self._cancelled = False

    def __enter__(self) -> "Subscription":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.cancel()

    def cancel(self) -> None:
        if not self._cancelled:
            self._cancelled = True
            self._cancel_fn()


def _encode_outbound(value: PayloadInput) -> Tuple[str, str]:
    if isinstance(value, Payload):
        if value.encoding == "utf8":
            return ("utf8", value.text)
        return ("base64", base64.b64encode(value.bytes).decode("ascii"))
    if isinstance(value, bytes):
        return ("base64", base64.b64encode(value).decode("ascii"))
    return ("utf8", value)


def _decode_inbound(raw: str, encoding: str) -> Payload:
    if encoding == "base64":
        return Payload(base64.b64decode(raw), encoding="base64")
    return Payload(raw.encode("utf-8"), encoding="utf8", text=raw)


@dataclass(frozen=True)
class PairingCode:
    """One-time wireless pairing code and QR payload created by the Hub."""

    id: str
    code: str
    qr_payload: str
    expires_at_ms: int
    max_uses: int
    _cancel_fn: Callable[[], bool] = field(repr=False, compare=False)

    def cancel(self) -> bool:
        return self._cancel_fn()


@dataclass(frozen=True)
class IncomingPairingRequest:
    """Inbound wireless approval pairing request waiting for Hub decision."""

    id: str
    peer_id: str
    device_id: str
    package_name: str
    app_name: str
    process_name: str
    platform: str
    model: str
    verification_code: str
    expires_at_ms: int
    _approve_fn: Callable[[], bool] = field(repr=False, compare=False)
    _reject_fn: Callable[[], bool] = field(repr=False, compare=False)

    def approve(self) -> bool:
        return self._approve_fn()

    def reject(self) -> bool:
        return self._reject_fn()


DEFAULT_STREAM_CHUNK_SIZE = 64 * 1024
DEFAULT_MAX_INBOUND_STREAM_BUFFER_CHUNKS = 256
DEFAULT_MAX_INBOUND_STREAM_BUFFER_BYTES = 16 * 1024 * 1024
_FILE_PREFIX = "__connekt.file.v1/"
_FILE_WINDOW = 4 * DEFAULT_STREAM_CHUNK_SIZE


_FILE_ERROR_CODE_MAP: Dict[str, str] = {
    "REJECTED": "STREAM_REJECTED",
    "STREAM_REJECTED": "STREAM_REJECTED",
    "CANCELLED": "STREAM_CANCELLED",
    "STREAM_CANCELLED": "STREAM_CANCELLED",
    "FILE_ERROR": "HANDLER_ERROR",
    "RECEIVE_ERROR": "HANDLER_ERROR",
}


def _normalize_file_error_code(code: str) -> str:
    return _FILE_ERROR_CODE_MAP.get(code, code)


def _to_raw_bytes(value: PayloadInput) -> bytes:
    if isinstance(value, Payload):
        return value.bytes
    if isinstance(value, bytes):
        return value
    return value.encode("utf-8")


def _wire_target(dst: TargetInput) -> Union[str, List[str]]:
    if isinstance(dst, str):
        if dst.strip():
            return dst
    elif isinstance(dst, Sequence):
        peers = list(dst)
        if peers and all(isinstance(peer, str) and peer.strip() for peer in peers):
            return peers
    raise ConnektError("INVALID_REQUEST", "Select at least one destination")


class OutboundStream:
    """Sender handle for a 0-RTT unidirectional outbound stream over binary Control WS frames."""

    def __init__(self, client: "ControlConnection", stream_id: int, channel: str) -> None:
        self._client = client
        self.stream_id = stream_id
        self.channel = channel
        self._closed = False
        self._remote_error: Optional[ConnektError] = None
        # Serialize whole writes and EOF. A remote close must still be able to
        # interrupt a blocked write, so it only takes the short-lived state lock.
        self._write_lock = threading.Lock()
        self._lock = threading.Lock()

    def __enter__(self) -> "OutboundStream":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if exc_type is not None:
            self.abort(str(exc))
        else:
            self.close()

    @property
    def is_closed(self) -> bool:
        with self._lock:
            return self._closed

    def _on_remote_close(self, code: str, message: str) -> None:
        with self._lock:
            self._closed = True
            self._remote_error = ConnektError(code, message)

    def write(self, data: PayloadInput) -> None:
        with self._write_lock:
            self._write(_to_raw_bytes(data))

    def _write(self, raw: bytes) -> None:
        with self._lock:
            if self._closed:
                raise self._remote_error or ConnektError("STREAM_CANCELLED", "Stream is already closed")
        for offset in range(0, len(raw), DEFAULT_STREAM_CHUNK_SIZE):
            with self._lock:
                if self._closed:
                    raise self._remote_error or ConnektError("STREAM_CANCELLED", "Stream closed mid-write")
            try:
                self._client._send_stream_chunk(
                    self.stream_id, raw[offset : offset + DEFAULT_STREAM_CHUNK_SIZE]
                )
            except (ConnektError, OSError) as exc:
                reason = "Write interrupted. The stream may contain partial data"
                self.abort(reason)
                raise ConnektError("STREAM_CANCELLED", f"{reason}. {exc}") from exc

    def try_write(self, data: PayloadInput) -> bool:
        """Return False without sending if closed or another writer is active."""
        if not self._write_lock.acquire(blocking=False):
            return False
        try:
            if self.is_closed:
                return False
            self._write(_to_raw_bytes(data))
            return True
        finally:
            self._write_lock.release()

    def close(self) -> None:
        with self._write_lock:
            with self._lock:
                if self._closed:
                    return
                self._closed = True
            self._client._close_outbound_stream(self.stream_id, True)

    def abort(self, reason: str = "aborted") -> None:
        with self._lock:
            if self._closed:
                return
            self._closed = True
        self._client._close_outbound_stream(self.stream_id, False, "HANDLER_ERROR", reason)


class InboundStream:
    """Receiver handle for an incoming unidirectional stream (`for chunk in stream:`)."""

    def __init__(
        self,
        client: "ControlConnection",
        stream_id: int,
        src: str,
        channel: str,
        meta: Dict[str, str],
        max_buffered_chunks: int = DEFAULT_MAX_INBOUND_STREAM_BUFFER_CHUNKS,
        max_buffered_bytes: int = DEFAULT_MAX_INBOUND_STREAM_BUFFER_BYTES,
    ) -> None:
        self._client = client
        self.stream_id = stream_id
        self.src = src
        self.channel = channel
        self.meta = dict(meta)
        self._max_buffered = max(1, max_buffered_chunks)
        self._max_buffered_bytes = max(1, max_buffered_bytes)
        if channel.startswith(_FILE_PREFIX):
            self._max_buffered_bytes = min(self._max_buffered_bytes, _FILE_WINDOW)
        self._chunks: Deque[Payload] = deque()
        self._buffered_bytes = 0
        self._closed = False
        self._cancelled = False
        self._reading = False
        self._error: Optional[ConnektError] = None
        self._lock = threading.Lock()
        self._cond = threading.Condition(self._lock)

    @property
    def is_finished(self) -> bool:
        with self._lock:
            return self._closed

    def _push_chunk(self, data: bytes) -> None:
        with self._cond:
            while (
                len(self._chunks) >= self._max_buffered
                or (self._buffered_bytes + len(data) > self._max_buffered_bytes and len(self._chunks) > 0)
            ) and not self._closed:
                self._cond.wait()
            if self._closed:
                return
            self._chunks.append(Payload(data, encoding="base64"))
            self._buffered_bytes += len(data)
            self._cond.notify_all()

    def _try_push_chunk(self, data: bytes) -> bool:
        """Non-blocking push used by the shared control reader thread.

        Returns `True` if accepted (or stream already finished), or `False` if the stream's
        receive buffer overflowed and was failed locally so the caller can cancel upstream.
        """
        with self._cond:
            if self._closed:
                return True
            next_bytes = self._buffered_bytes + len(data)
            if len(self._chunks) >= self._max_buffered or next_bytes > self._max_buffered_bytes:
                self._closed = True
                self._chunks.clear()
                self._buffered_bytes = 0
                self._error = ConnektError(
                    "STREAM_CANCELLED",
                    f"Inbound stream {self.stream_id} receive buffer overflow "
                    f"(limit={self._max_buffered} chunks / {self._max_buffered_bytes} bytes)",
                )
                self._cond.notify_all()
                return False
            self._chunks.append(Payload(data, encoding="base64"))
            self._buffered_bytes = next_bytes
            self._cond.notify_all()
            return True

    def _push_close(self, ok: bool, err_code: Optional[str] = None, err_msg: Optional[str] = None) -> None:
        with self._cond:
            if self._closed:
                return
            self._closed = True
            if not ok:
                self._error = ConnektError(err_code or "INTERNAL_ERROR", err_msg or "stream error")
            self._cond.notify_all()

    def reject(self, reason: str = "rejected") -> None:
        with self._cond:
            if self._closed:
                return
            self._closed = True
            self._cancelled = True
            self._chunks.clear()
            self._buffered_bytes = 0
            self._cond.notify_all()
        self._client._terminate_inbound_stream(self, "STREAM_REJECTED", reason)

    def cancel(self, reason: str = "cancelled") -> None:
        with self._cond:
            if self._closed:
                return
            self._closed = True
            self._cancelled = True
            self._chunks.clear()
            self._buffered_bytes = 0
            self._cond.notify_all()
        self._client._terminate_inbound_stream(self, "STREAM_CANCELLED", reason)

    def __iter__(self) -> Iterator[Payload]:
        with self._cond:
            if self._reading:
                raise ConnektError("INVALID_REQUEST", "A stream can only have one active reader")
            self._reading = True
        try:
            while True:
                with self._cond:
                    while not self._chunks and not self._closed:
                        self._cond.wait()
                    if self._cancelled:
                        return
                    if self._chunks:
                        item = self._chunks.popleft()
                        self._buffered_bytes = max(0, self._buffered_bytes - len(item))
                        self._cond.notify_all()
                    elif self._error is not None:
                        raise self._error
                    else:
                        return
                yield item
        finally:
            try:
                if not self.is_finished:
                    self.cancel("iterator exited before EOF")
            finally:
                with self._cond:
                    self._reading = False
                    self._chunks.clear()
                    self._buffered_bytes = 0
                    self._cond.notify_all()


class ConnektChannel:
    """Send messages, requests, and streams from the Hub to connected Clients."""

    def __init__(self, client: "ControlConnection", name: str) -> None:
        self._client = client
        self.name = name

    def send_to(self, to: TargetInput, data: PayloadInput) -> int:
        """Send to one peer, a sequence of peers, or a dynamic target. Return the delivery count."""
        return self._client._send(to, self.name, data)

    def broadcast(self, data: PayloadInput) -> int:
        """Send to every connected peer and return the delivery count."""
        return self.send_to(Target.ALL, data)

    def request_to(
        self,
        to: str,
        data: PayloadInput = "",
        timeout_ms: Optional[int] = None,
    ) -> Payload:
        """Request one reply from a single peer."""
        return self._client._request(to, self.name, data, timeout_ms=timeout_ms)

    def open_stream(
        self,
        to: TargetInput,
        meta: Optional[Dict[str, str]] = None,
    ) -> OutboundStream:
        """Opens a 0-RTT unidirectional outbound stream to a single peer, sequence of peers, or Target.ALL."""
        return self._client._open_stream(to, self.name, meta or {})

    @overload
    def send_file_to(
        self,
        to: str,
        source: "PathInput",
        *,
        id: Optional[str] = None,
        name: Optional[str] = None,
        mime: Optional[str] = None,
        meta: Optional[Dict[str, str]] = None,
        timeout_ms: int = 30_000,
        on_progress: Optional[Callable[["FileProgress"], None]] = None,
        cancel_event: Optional[threading.Event] = None,
        max_bytes_per_sec: Optional[int] = None,
    ) -> "FileReceipt": ...

    @overload
    def send_file_to(
        self,
        to: Sequence[str],
        source: "PathInput",
        *,
        id: Optional[str] = None,
        name: Optional[str] = None,
        mime: Optional[str] = None,
        meta: Optional[Dict[str, str]] = None,
        timeout_ms: int = 30_000,
        on_progress: Optional[Callable[["FileProgress"], None]] = None,
        cancel_event: Optional[threading.Event] = None,
        max_bytes_per_sec: Optional[int] = None,
    ) -> List["FileResult"]: ...

    def send_file_to(
        self, to: TargetInput, source: "PathInput", *, id: Optional[str] = None,
        name: Optional[str] = None, mime: Optional[str] = None, meta: Optional[Dict[str, str]] = None,
        timeout_ms: int = 30_000,
        on_progress: Optional[Callable[["FileProgress"], None]] = None,
        cancel_event: Optional[threading.Event] = None,
        max_bytes_per_sec: Optional[int] = None,
    ) -> Union["FileReceipt", List["FileResult"]]:
        """Wait for verified save. A sequence returns one result per distinct target."""
        return self._client._files.send(
            self._client, self.name, to, source, id=id, name=name, mime=mime, meta=meta,
            timeout_ms=timeout_ms, on_progress=on_progress, cancel_event=cancel_event,
            max_bytes_per_sec=max_bytes_per_sec,
        )

    def broadcast_file(
        self,
        source: "PathInput",
        *,
        id: Optional[str] = None,
        name: Optional[str] = None,
        mime: Optional[str] = None,
        meta: Optional[Dict[str, str]] = None,
        timeout_ms: int = 30_000,
        on_progress: Optional[Callable[["FileProgress"], None]] = None,
        cancel_event: Optional[threading.Event] = None,
        max_bytes_per_sec: Optional[int] = None,
    ) -> List["FileResult"]:
        """Send to the clients that are online at the time of this call."""
        from ._files import _validate_send_options
        _, file_id, _, metadata = _validate_send_options(
            self.name,
            source,
            id=id,
            name=name,
            mime=mime,
            meta=meta,
            timeout_ms=timeout_ms,
            max_bytes_per_sec=max_bytes_per_sec,
        )
        peers = [peer.peer_id for peer in self._client.peers if peer.transports]
        if not peers:
            return []
        return self._client._files.send(
            self._client,
            self.name,
            peers,
            source,
            id=file_id,
            name=name,
            mime=mime,
            meta=metadata,
            timeout_ms=timeout_ms,
            on_progress=on_progress,
            cancel_event=cancel_event,
            max_bytes_per_sec=max_bytes_per_sec,
        )

    def wait_for_registration(self, kind: str, timeout_ms: Optional[int] = None) -> None:
        """Confirm ownership of a request or stream handler on this Hub connection."""
        if kind not in ("request", "stream", "file"):
            raise ConnektError("INVALID_REQUEST", "Expected request, stream or file")
        with self._client._lock:
            ws = self._client._ws
        if ws is None:
            raise ConnektError("PEER_OFFLINE", "Control is offline")
        timeout = timeout_ms if timeout_ms is not None else self._client.default_timeout_ms
        channel = _FILE_PREFIX + self.name if kind == "file" else self.name
        for action in (("request", "stream") if kind == "file" else (kind,)):
            self._client._control_call(ws, {"action": "registration_status", "ch": channel, "kind": action}, timeout)

    def on_file(self, handler: Callable[["IncomingFile"], None]) -> Subscription:
        """Register a receiver. Call save_to or reject for each incoming file."""
        from ._files import on_file
        return on_file(self._client, self.name, handler)

    def on_message(self, listener: Callable[[IncomingMessage], None]) -> Subscription:
        """Subscribes to incoming DATA messages on this channel. Call `cancel()` to unregister."""
        return self._client._on_message(self.name, listener)

    def on_request(self, handler: Callable[[IncomingRequest], PayloadInput]) -> Subscription:
        """Replies to device requests only on the connection that received them."""
        return self._client._on_request(self.name, handler)

    def on_stream(self, handler: Callable[[InboundStream], None]) -> Subscription:
        """Registers a handler for incoming streams on this channel. Call `cancel()` to unregister."""
        return self._client._on_stream(self.name, handler)


class _PendingRequest:
    __slots__ = ("event", "result", "error")

    def __init__(self) -> None:
        self.event = threading.Event()
        self.result: Optional[Payload] = None
        self.error: Optional[ConnektError] = None


class _PendingFileTransfer:
    __slots__ = (
        "call_id",
        "dst",
        "file_id",
        "name",
        "on_progress",
        "cancel_fn",
        "event",
        "result",
        "error",
        "receive_channel",
        "last_activity",
        "progressed",
        "confirming",
    )

    def __init__(
        self,
        call_id: str,
        dst: str,
        file_id: str,
        name: str,
        on_progress: Optional[Callable[["FileProgress"], None]],
        cancel_fn: Callable[[], None],
    ) -> None:
        self.call_id = call_id
        self.receive_channel: Optional[str] = None
        self.dst = dst
        self.file_id = file_id
        self.name = name
        self.on_progress = on_progress
        self.cancel_fn = cancel_fn
        self.event = threading.Event()
        self.result: Optional["FileReceipt"] = None
        self.error: Optional[ConnektError] = None
        self.last_activity = time.monotonic()
        self.progressed = False
        self.confirming = False


class ControlConnection:
    """HTTP and WebSocket access to the Hub started by this application."""

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:9527",
        default_timeout_ms: int = 5000,
        token: Optional[str] = None,
        app_id: Optional[str] = None,
    ) -> None:
        from ._files import FileCoordinator
        self._files = FileCoordinator()
        self.base_url = base_url.rstrip("/")
        self.default_timeout_ms = default_timeout_ms
        trimmed_token = token.strip() if isinstance(token, str) else ""
        self._token: Optional[str] = trimmed_token or None
        self._app_id = (app_id or "").strip()

        self._lock = threading.Lock()
        self._stream_subscription_lock = threading.Lock()
        self._request_subscription_lock = threading.Lock()
        self._filter_channels: List[str] = []
        self._filter_peers: List[str] = []
        self._connect_gen: int = 0
        self._ws: Optional[SimpleWebSocket] = None
        self._reader_thread: Optional[threading.Thread] = None
        self._in_flight_ws: Dict[int, SimpleWebSocket] = {}
        self._pending_connect_cancels: Dict[int, Callable[[ConnektError], None]] = {}
        self._peers: List[PeerInfo] = []
        self._msg_listeners: Dict[str, List[Callable[[IncomingMessage], None]]] = {}
        self._any_msg_listeners: List[Callable[[IncomingMessage], None]] = []
        self._req_handlers: Dict[str, Callable[[IncomingRequest], PayloadInput]] = {}
        self._stream_handlers: Dict[str, Callable[[InboundStream], None]] = {}
        self._outbound_streams: Dict[int, OutboundStream] = {}
        self._inbound_streams: Dict[int, InboundStream] = {}
        self._stream_seq = 1
        self._request_stops: set[threading.Event] = set()
        self._request_slots = threading.BoundedSemaphore(64)
        self._stream_slots = threading.BoundedSemaphore(64)
        self._messages: Dict[tuple, Deque[Tuple[IncomingMessage, list, list]]] = {}
        self._ready_messages: Deque[tuple] = deque()
        self._message_count = 0
        self._message_bytes = 0
        self._message_workers = 0
        self._message_rejections = 0
        self._call_seq = 0
        self._pending_requests: Dict[str, _PendingRequest] = {}
        self._pending_file_sends: Dict[str, _PendingFileTransfer] = {}
        self._native_file_send_supported = True
        self._native_file_receive_supported = False
        self._native_receivers: Dict[str, Callable[["IncomingFile"], None]] = {}
        self._pending_file_receives: Dict[str, _PendingFileTransfer] = {}
        self._peers_listeners: List[Callable[[List[PeerInfo]], None]] = []
        self._pairing_request_listeners: List[Callable[[IncomingPairingRequest], None]] = []
        self._pairing_subscription_lock = threading.Lock()

    def __enter__(self) -> "ControlConnection":
        self.connect()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    @property
    def peers(self) -> List[PeerInfo]:
        with self._lock:
            return list(self._peers)

    def channel(self, name: str) -> ConnektChannel:
        return ConnektChannel(self, name)

    def _is_loopback(self) -> bool:
        host = (urllib.parse.urlparse(self.base_url).hostname or "").lower()
        return host in ("127.0.0.1", "localhost", "::1")

    def _can_use_native_file_send(self) -> bool:
        if not self._is_loopback():
            return False
        with self._lock:
            return self._ws is not None and self._native_file_send_supported

    def _drain_pending_calls_locked(self) -> Tuple[List[_PendingRequest], List[_PendingFileTransfer]]:
        for stop in self._request_stops:
            stop.set()
        self._request_stops.clear()
        self._messages.clear()
        self._ready_messages.clear()
        self._message_count = 0
        self._message_bytes = 0
        pending_reqs = list(self._pending_requests.values())
        pending_files = list(self._pending_file_sends.values()) + list(self._pending_file_receives.values())
        self._pending_file_receives.clear()
        self._native_file_receive_supported = False
        self._pending_requests.clear()
        self._pending_file_sends.clear()
        return pending_reqs, pending_files

    @staticmethod
    def _fail_pending_calls(
        pending_reqs: List[_PendingRequest],
        pending_files: List[_PendingFileTransfer],
        err: ConnektError,
    ) -> None:
        for req in pending_reqs:
            if req.error is None:
                req.error = err
            req.event.set()
        for fsend in pending_files:
            if fsend.error is None:
                fsend.error = err if fsend.receive_channel else ConnektError(
                    "CONFIRMATION_UNKNOWN", f"Hub did not confirm the file result: {err}"
                )
            fsend.event.set()

    def _begin_connect_attempt(self) -> int:
        superseded_err = ConnektError(
            "CLOSED",
            "ControlConnection connect attempt was superseded by a newer connect()",
        )
        with self._lock:
            self._connect_gen += 1
            gen = self._connect_gen
            self._native_file_send_supported = True
            old_ws = self._ws
            old_thread = self._reader_thread
            self._ws = None
            self._reader_thread = None
            out_streams = list(self._outbound_streams.values())
            in_streams = list(self._inbound_streams.values())
            self._outbound_streams.clear()
            self._inbound_streams.clear()
            pending_reqs, pending_files = self._drain_pending_calls_locked()
            pending_cancels = list(self._pending_connect_cancels.values())
            self._pending_connect_cancels.clear()
            in_flight_sockets = list(self._in_flight_ws.values())
            self._in_flight_ws.clear()
        self._fail_pending_calls(
            pending_reqs,
            pending_files,
            ConnektError("PEER_OFFLINE", "Control WebSocket closed"),
        )
        self._finish_teardown(
            old_ws,
            old_thread,
            out_streams,
            in_streams,
            pending_cancels,
            in_flight_sockets,
            superseded_err,
        )
        return gen

    def _finish_teardown(
        self,
        ws: Optional[SimpleWebSocket],
        thread: Optional[threading.Thread],
        out_streams: List[OutboundStream],
        in_streams: List[InboundStream],
        pending_cancels: List[Callable[[ConnektError], None]],
        in_flight_sockets: List[SimpleWebSocket],
        cancel_err: ConnektError,
    ) -> None:
        for cancel_fn in pending_cancels:
            try:
                cancel_fn(cancel_err)
            except Exception:
                pass
        for s in out_streams:
            s._on_remote_close("PEER_OFFLINE", "Control WebSocket closed")
        for s in in_streams:
            s._push_close(False, "PEER_OFFLINE", "Control WebSocket closed")
        for sock_ws in in_flight_sockets:
            if sock_ws is not ws:
                try:
                    sock_ws.close()
                except Exception:
                    pass
        if ws is not None:
            try:
                ws.close()
            except Exception:
                pass
        if thread is not None and thread is not threading.current_thread():
            try:
                thread.join(timeout=1.0)
            except RuntimeError:
                pass

    def _scoped_url(self, url: str) -> str:
        if not self._app_id:
            return url
        return url + ("&" if "?" in url else "?") + urllib.parse.urlencode({"app_id": self._app_id})

    def connect(self, timeout: float = 5.0) -> None:
        """End existing streams, sync subscriptions, and wait for the initial peer list."""
        deadline = time.monotonic() + max(0.0, timeout)
        gen = self._begin_connect_attempt()
        ws_url = self.base_url.replace("https://", "wss://").replace("http://", "ws://") + "/api/v1/control"
        ws_headers: Optional[Dict[str, str]] = None
        if self._token is not None:
            ws_url = f"{ws_url}?token={urllib.parse.quote(self._token, safe='')}"
            ws_headers = {"Authorization": f"Bearer {self._token}"}

        def _track_upgrade(sock: socket.socket) -> None:
            # There is no WebSocket to close yet. Interrupt TLS or HTTP reads directly.
            def _interrupt(_err: ConnektError) -> None:
                try:
                    sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

            with self._lock:
                if self._connect_gen != gen:
                    raise ConnektError("CLOSED", "ControlConnection closed during connect handshake")
                self._pending_connect_cancels[gen] = _interrupt

        try:
            ws = SimpleWebSocket.connect(
                self._scoped_url(ws_url), timeout=max(0.001, deadline - time.monotonic()),
                headers=ws_headers, on_socket=_track_upgrade,
            )
        except Exception as exc:
            with self._lock:
                self._pending_connect_cancels.pop(gen, None)
                cancelled = self._connect_gen != gen
            if cancelled:
                raise ConnektError("CLOSED", "ControlConnection closed during connect handshake")
            if isinstance(exc, WebSocketUpgradeError):
                if exc.status == 409:
                    raise ConnektError("APP_ID_MISMATCH", "The app ID does not match this Hub") from exc
                if exc.status == 401:
                    raise ConnektError("UNAUTHORIZED", "Hub rejected the control token (HTTP 401)") from exc
                if exc.status == 403:
                    raise ConnektError("FORBIDDEN", "Hub denied control access (HTTP 403)") from exc
            elif isinstance(exc, (socket.timeout, TimeoutError)):
                raise ConnektError("TIMEOUT", "Timed out connecting to Hub") from exc
            elif isinstance(exc, (OSError, EOFError)):
                raise ConnektError("PEER_OFFLINE", "Cannot reach Hub. Check its address and whether it is running.") from exc
            raise

        with self._lock:
            self._pending_connect_cancels.pop(gen, None)
            cancelled = self._connect_gen != gen
            if not cancelled:
                self._in_flight_ws[gen] = ws
        if cancelled:
            ws.close()
            raise ConnektError("CLOSED", "ControlConnection closed during connect handshake")

        ready_event = threading.Event()
        ready_lock = threading.Lock()
        ready_ok = False
        ready_error: Optional[ConnektError] = None

        def _cancel_pending(err: ConnektError) -> None:
            nonlocal ready_error
            with ready_lock:
                if not ready_ok and ready_error is None:
                    ready_error = err
                    ready_event.set()

        def _register_handlers() -> None:
            # Send only after checking the Hub's first snapshot. Keep the socket
            # private until the registrations match even if handlers change mid-send.
            registered: Dict[str, str] = {}
            advertised: Optional[str] = None
            pairing_registered = False
            while True:
                with self._lock:
                    if self._connect_gen != gen or self._reader_thread is not threading.current_thread():
                        raise ConnektError("CLOSED", "ControlConnection closed during connect handshake")
                    desired = {ch: self._stream_registration(ch) for ch in self._stream_handlers}
                    desired_pairing = bool(self._pairing_request_listeners)
                    subscription = self._subscription_json()
                    if desired == registered and subscription == advertised and desired_pairing == pairing_registered:
                        self._in_flight_ws.pop(gen, None)
                        self._ws = ws
                        return
                if time.monotonic() >= deadline:
                    raise ConnektError("TIMEOUT", "Timed out registering control handlers")
                if subscription != advertised:
                    ws.send_text(subscription)
                    advertised = subscription
                for ch in registered.keys() - desired.keys():
                    ws.send_text(json.dumps({"action": "unregister_stream", "ch": ch}))
                for ch, registration in desired.items():
                    if registered.get(ch) != registration:
                        ws.send_text(registration)
                registered = desired
                if desired_pairing != pairing_registered:
                    action = "register_pairing_requests" if desired_pairing else "unregister_pairing_requests"
                    ws.send_text(json.dumps({"action": action}))
                    pairing_registered = desired_pairing

        def _read_loop() -> None:
            nonlocal ready_ok, ready_error
            loop_error: Optional[Exception] = None
            try:
                while True:
                    item = ws.recv()
                    if item is None:
                        break
                    opcode, raw = item
                    if opcode == OPCODE_BINARY:
                        if ready_ok and len(raw) >= 4:
                            sid = struct.unpack(">I", raw[:4])[0]
                            with self._lock:
                                if self._connect_gen != gen or self._ws is not ws:
                                    break
                                inbound = self._inbound_streams.get(sid)
                            if inbound is not None:
                                if not inbound._try_push_chunk(raw[4:]):
                                    self._terminate_inbound_stream(
                                        inbound,
                                        "STREAM_CANCELLED",
                                        f"Inbound stream {sid} receive buffer overflow",
                                    )
                        continue
                    if opcode != OPCODE_TEXT:
                        continue
                    msg = json.loads(raw.decode("utf-8"))
                    if msg.get("event") == "peer_list":
                        if msg.get("app_id", "") != self._app_id:
                            _cancel_pending(ConnektError("APP_ID_MISMATCH", "The app ID does not match this Hub"))
                            ws.close()
                            break
                        peers = msg.get("peers")
                        if not isinstance(peers, list):
                            raise ValueError("peer_list requires a peers array")
                        parsed = [PeerInfo.from_dict(p) for p in peers]
                        if any(not isinstance(p.peer_id, str) or not p.peer_id.strip() for p in parsed):
                            raise ValueError("peer_list contains an invalid peer ID")
                        if not ready_ok:
                            with self._lock:
                                if self._connect_gen != gen:
                                    break
                                self._native_file_receive_supported = self._is_loopback() and msg.get("native_file_receive") is True
                            _register_handlers()
                        with self._lock:
                            if self._connect_gen != gen or self._ws is not ws:
                                break
                            self._peers = parsed
                        with ready_lock:
                            if not ready_ok and ready_error is None:
                                ready_ok = True
                                ready_event.set()
                        self._emit_peers(parsed)
                    elif ready_ok:
                        with self._lock:
                            if self._connect_gen != gen or self._ws is not ws:
                                break
                        self._handle_event(msg, expected_gen=gen)
            except Exception as exc:
                loop_error = exc
            finally:
                with ready_lock:
                    if not ready_ok and ready_error is None:
                        if isinstance(loop_error, ConnektError):
                            ready_error = loop_error
                        elif loop_error is not None:
                            ready_error = ConnektError(
                                "INTERNAL_ERROR",
                                f"Control WebSocket error before initial peer_list: {loop_error}",
                            )
                        else:
                            ready_error = ConnektError(
                                "INTERNAL_ERROR",
                                "Control WebSocket closed before initial peer_list",
                            )
                        ready_event.set()
                with self._lock:
                    self._in_flight_ws.pop(gen, None)
                    lost_peers = False
                    if self._ws is ws:
                        self._ws = None
                        lost_peers = bool(self._peers)
                        self._peers = []
                        out_streams = list(self._outbound_streams.values())
                        in_streams = list(self._inbound_streams.values())
                        self._outbound_streams.clear()
                        self._inbound_streams.clear()
                        pending_reqs, pending_files = self._drain_pending_calls_locked()
                    else:
                        out_streams = []
                        in_streams = []
                        pending_reqs = []
                        pending_files = []
                    if self._reader_thread is threading.current_thread():
                        self._reader_thread = None
                self._fail_pending_calls(
                    pending_reqs,
                    pending_files,
                    ConnektError("PEER_OFFLINE", "Control WebSocket closed"),
                )
                for s in out_streams:
                    s._on_remote_close("PEER_OFFLINE", "Control WebSocket closed")
                for s in in_streams:
                    s._push_close(False, "PEER_OFFLINE", "Control WebSocket closed")
                ws.close()
                if lost_peers:
                    self._emit_peers([], expected_gen=gen)

        thread = threading.Thread(target=_read_loop, name="connekt-control-ws", daemon=True)
        try:
            with self._lock:
                if self._connect_gen != gen:
                    raise ConnektError("CLOSED", "ControlConnection closed during connect handshake")
                self._reader_thread = thread
                self._pending_connect_cancels[gen] = _cancel_pending
                thread.start()
        except Exception:
            with self._lock:
                self._in_flight_ws.pop(gen, None)
                self._pending_connect_cancels.pop(gen, None)
                if self._reader_thread is thread:
                    self._reader_thread = None
            ws.close()
            raise

        try:
            remaining = max(0.0, deadline - time.monotonic())
            if not ready_event.wait(timeout=remaining):
                with ready_lock:
                    if not ready_ok and ready_error is None:
                        ready_error = ConnektError(
                            "TIMEOUT",
                            "Timed out waiting for initial peer_list from daemon",
                        )
                    err = ready_error
                self._cleanup_connection(ws, thread)
                raise err or ConnektError("TIMEOUT", "Timed out waiting for initial peer_list from daemon")

            with ready_lock:
                ok = ready_ok
                err = ready_error
            if not ok:
                self._cleanup_connection(ws, thread)
                raise err or ConnektError(
                    "INTERNAL_ERROR",
                    "Control WebSocket closed before initial peer_list",
                )

            with self._lock:
                closed_after_ready = self._connect_gen != gen or self._ws is not ws
            if closed_after_ready:
                self._cleanup_connection(ws, thread)
                raise ConnektError("CLOSED", "ControlConnection closed during connect")
        finally:
            with self._lock:
                self._pending_connect_cancels.pop(gen, None)

    def _cleanup_connection(
        self,
        ws: Optional[SimpleWebSocket],
        thread: Optional[threading.Thread],
    ) -> None:
        with self._lock:
            if ws is None or self._ws is ws:
                if ws is None:
                    ws = self._ws
                self._ws = None
                out_streams = list(self._outbound_streams.values())
                in_streams = list(self._inbound_streams.values())
                self._outbound_streams.clear()
                self._inbound_streams.clear()
                pending_reqs, pending_files = self._drain_pending_calls_locked()
            else:
                out_streams = []
                in_streams = []
                pending_reqs = []
                pending_files = []
            if thread is None or self._reader_thread is thread:
                if thread is None:
                    thread = self._reader_thread
                self._reader_thread = None
        self._fail_pending_calls(
            pending_reqs,
            pending_files,
            ConnektError("PEER_OFFLINE", "Control WebSocket closed"),
        )
        for s in out_streams:
            s._on_remote_close("PEER_OFFLINE", "Control WebSocket closed")
        for s in in_streams:
            s._push_close(False, "PEER_OFFLINE", "Control WebSocket closed")
        if ws is not None:
            try:
                ws.close()
            except Exception:
                pass
        if thread is not None and thread is not threading.current_thread():
            try:
                thread.join(timeout=1.0)
            except RuntimeError:
                pass

    def close(self) -> None:
        self._files.close()
        close_err = ConnektError("CLOSED", "ControlConnection closed during connect")
        with self._lock:
            self._connect_gen += 1
            ws = self._ws
            self._peers = []
            thread = self._reader_thread
            self._ws = None
            self._reader_thread = None
            out_streams = list(self._outbound_streams.values())
            in_streams = list(self._inbound_streams.values())
            self._outbound_streams.clear()
            self._inbound_streams.clear()
            pending_reqs, pending_files = self._drain_pending_calls_locked()
            pending_cancels = list(self._pending_connect_cancels.values())
            self._pending_connect_cancels.clear()
            in_flight_sockets = list(self._in_flight_ws.values())
            self._in_flight_ws.clear()
        self._fail_pending_calls(
            pending_reqs,
            pending_files,
            ConnektError("PEER_OFFLINE", "Control WebSocket closed"),
        )
        self._finish_teardown(
            ws,
            thread,
            out_streams,
            in_streams,
            pending_cancels,
            in_flight_sockets,
            close_err,
        )

    def list_android_usb_devices(self) -> List[Dict[str, Any]]:
        return self._http_json("GET", "/api/v1/android-usb")["devices"]

    def list_paired_clients(self) -> List[str]:
        return self._http_json("GET", "/api/v1/pairings")["peers"]

    def forget_client(self, peer_id: str) -> bool:
        path = "/api/v1/pairings/" + urllib.parse.quote(peer_id, safe="")
        return self._http_json("DELETE", path)["forgotten"]

    def create_pairing_code(
        self,
        *,
        ttl_ms: Optional[int] = None,
        max_uses: Optional[int] = None,
    ) -> PairingCode:
        body: Dict[str, Any] = {}
        if ttl_ms is not None:
            body["ttl_ms"] = ttl_ms
        if max_uses is not None:
            body["max_uses"] = max_uses
        raw = self._http_json("POST", "/api/v1/pairing/codes", body)
        code_id = str(raw["id"])

        def _cancel() -> bool:
            path = "/api/v1/pairing/codes/" + urllib.parse.quote(code_id, safe="")
            return bool(self._http_json("DELETE", path).get("cancelled", False))

        return PairingCode(
            id=code_id,
            code=str(raw["code"]),
            qr_payload=str(raw["qr_payload"]),
            expires_at_ms=int(raw["expires_at_ms"]),
            max_uses=int(raw["max_uses"]),
            _cancel_fn=_cancel,
        )

    def _respond_pairing_request(self, request_id: str, approve: bool) -> bool:
        action = "approve" if approve else "reject"
        path = "/api/v1/pairing/requests/" + urllib.parse.quote(request_id, safe="") + "/" + action
        try:
            return bool(self._http_json("POST", path).get("ok", False))
        except ConnektError:
            return False

    def on_pairing_request(
        self,
        listener: Callable[[IncomingPairingRequest], None],
    ) -> Subscription:
        with self._pairing_subscription_lock:
            with self._lock:
                was_empty = not self._pairing_request_listeners
                self._pairing_request_listeners.append(listener)
                ws = self._ws
            if was_empty and ws is not None:
                try:
                    ws.send_text(json.dumps({"action": "register_pairing_requests"}))
                except Exception:
                    with self._lock:
                        if listener in self._pairing_request_listeners:
                            self._pairing_request_listeners.remove(listener)
                    raise

        def _cancel() -> None:
            with self._pairing_subscription_lock:
                with self._lock:
                    if listener not in self._pairing_request_listeners:
                        return
                    self._pairing_request_listeners.remove(listener)
                    now_empty = not self._pairing_request_listeners
                    cur_ws = self._ws
                if now_empty and cur_ws is not None:
                    try:
                        cur_ws.send_text(json.dumps({"action": "unregister_pairing_requests"}))
                    except OSError:
                        pass

        return Subscription(_cancel)

    def connect_android_usb(self, device_id: str) -> str:
        return self._http_json("POST", "/api/v1/android-usb", {"id": device_id}, http_timeout=150.0)["mode"]

    def health(self) -> Dict[str, Any]:
        return self._http_json("GET", "/api/v1/health")

    def refresh_peers(self) -> List[PeerInfo]:
        """Fetches the latest online peer snapshot via HTTP REST and updates `peers`."""
        with self._lock:
            previous = self._peers
            generation = self._connect_gen
        resp = self._http_json("GET", "/api/v1/peers")
        peers = [PeerInfo.from_dict(p) for p in resp.get("peers", [])]
        with self._lock:
            # A live event or reconnect during the HTTP request supersedes this snapshot.
            if self._peers is previous and self._connect_gen == generation:
                self._peers = peers
            return list(self._peers)

    def on_peers_changed(self, listener: Callable[[List[PeerInfo]], None]) -> Subscription:
        with self._lock:
            self._peers_listeners.append(listener)

        def _cancel() -> None:
            with self._lock:
                if listener in self._peers_listeners:
                    self._peers_listeners.remove(listener)

        return Subscription(_cancel)

    def on_any_message(self, listener: Callable[[IncomingMessage], None]) -> Subscription:
        with self._lock:
            self._any_msg_listeners.append(listener)

        def _cancel() -> None:
            with self._lock:
                if listener in self._any_msg_listeners:
                    self._any_msg_listeners.remove(listener)

        return Subscription(_cancel)

    def _subscription_json(self) -> str:
        # Caller holds _lock. Observing messages does not imply handling requests.
        return json.dumps({
            "action": "subscribe",
            "channels": self._filter_channels,
            "peers": self._filter_peers,
            "request_channels": list(self._req_handlers),
        })

    def subscribe_filter(
        self,
        channels: Optional[List[str]] = None,
        peers: Optional[List[str]] = None,
    ) -> None:
        """Applies an optional server-side subscription filter on the active Control WebSocket."""
        with self._request_subscription_lock:
            with self._lock:
                ws = self._ws
                if ws is None:
                    raise ConnektError("INTERNAL_ERROR", "Control WebSocket is not connected")
                self._filter_channels = list(channels or [])
                self._filter_peers = list(peers or [])
                subscription = self._subscription_json()
            ws.send_text(subscription)

    def _send(self, dst: TargetInput, ch: str, value: PayloadInput) -> int:
        enc, raw = _encode_outbound(value)
        wire_dst = _wire_target(dst)
        resp = self._http_json(
            "POST",
            "/api/v1/send",
            {"dst": wire_dst, "ch": ch, "payload_encoding": enc, "payload": raw},
        )
        if not resp.get("ok"):
            raise ConnektError(resp.get("err_code", "INTERNAL_ERROR"), resp.get("err_msg", "send failed"))
        return int(resp.get("delivered_count", 0))

    def _control_call(self, ws: SimpleWebSocket, action: Dict[str, Any], timeout_ms: int) -> Payload:
        with self._lock:
            if ws is not self._ws:
                raise ConnektError("PEER_OFFLINE", "Control connection changed")
            self._call_seq += 1
            call_id = f"req-{self._call_seq}"
            pending = _PendingRequest()
            self._pending_requests[call_id] = pending
        try:
            try:
                ws.send_text(json.dumps({**action, "call_id": call_id}))
            except OSError as exc:
                raise ConnektError("PEER_OFFLINE", f"Control WebSocket write failed: {exc}") from exc
            if not pending.event.wait(timeout=max(0.001, timeout_ms / 1000.0) + 2.0):
                raise ConnektError("TIMEOUT", "Timed out waiting for Hub")
            if pending.error is not None:
                raise pending.error
            return pending.result if pending.result is not None else Payload.EMPTY
        finally:
            with self._lock:
                self._pending_requests.pop(call_id, None)

    def _request(
        self,
        dst: str,
        ch: str,
        value: PayloadInput,
        timeout_ms: Optional[int] = None,
    ) -> Payload:
        if not isinstance(dst, str) or not dst.strip() or dst.strip() == Target.ALL:
            raise ConnektError("INVALID_REQUEST", "Choose one connected peer for a request")
        enc, raw = _encode_outbound(value)
        effective_timeout = timeout_ms if timeout_ms is not None else self.default_timeout_ms
        with self._lock:
            ws = self._ws
        if ws is not None:
            return self._control_call(ws, {"action": "request", "dst": dst, "ch": ch, "payload_encoding": enc,
                                           "payload": raw, "timeout_ms": effective_timeout}, effective_timeout)
        resp = self._http_json(
            "POST",
            "/api/v1/request",
            {
                "dst": dst,
                "ch": ch,
                "payload_encoding": enc,
                "payload": raw,
                "timeout_ms": effective_timeout,
            },
            http_timeout=(effective_timeout / 1000.0) + 2.0,
        )
        if not resp.get("ok"):
            raise ConnektError(resp.get("err_code", "INTERNAL_ERROR"), resp.get("err_msg", "request failed"))
        return _decode_inbound(resp.get("payload", ""), resp.get("payload_encoding", "utf8"))

    def send_file_native(
        self,
        dst: str,
        ch: str,
        path: "PathInput",
        *,
        id: str,
        name: str,
        mime: Optional[str] = None,
        meta: Optional[Dict[str, str]] = None,
        timeout_ms: int = 30_000,
        max_bytes_per_sec: Optional[int] = None,
        on_progress: Optional[Callable[["FileProgress"], None]] = None,
        cancel_event: Optional[threading.Event] = None,
        secondary_cancel: Optional[threading.Event] = None,
    ) -> "FileReceipt":
        if any(event is not None and event.is_set() for event in (cancel_event, secondary_cancel)):
            raise ConnektError("STREAM_CANCELLED", "File transfer cancelled")
        cancel_sent = threading.Event()
        with self._lock:
            ws = self._ws
            if ws is None:
                raise ConnektError("PEER_OFFLINE", "Control WebSocket is not connected")
            self._call_seq += 1
            call_id = f"file-{self._call_seq}"

            def _send_cancel() -> None:
                with self._lock:
                    if cancel_sent.is_set() or pending.confirming or pending.event.is_set():
                        return
                    cancel_sent.set()
                    cur_ws = self._ws
                if cur_ws is ws:
                    with suppress(OSError, ConnektError):
                        cur_ws.send_text(json.dumps({"action": "file_cancel", "call_id": call_id}))

            pending = _PendingFileTransfer(call_id, dst, id, name, on_progress, _send_cancel)
            self._pending_file_sends[call_id] = pending

        action_payload: Dict[str, Any] = {
            "action": "file_send",
            "call_id": call_id,
            "dst": dst,
            "ch": ch,
            "path": os.path.abspath(os.fspath(path)),
            "id": id,
            "name": name,
            "mime": mime,
            "meta": dict(meta) if meta else {},
            "timeout_ms": timeout_ms,
            "max_bytes_per_sec": max_bytes_per_sec if max_bytes_per_sec is not None else 0,
        }
        try:
            try:
                ws.send_text(json.dumps(action_payload))
            except Exception as exc:
                if isinstance(exc, OSError):
                    raise ConnektError("PEER_OFFLINE", f"Control WebSocket write failed: {exc}") from exc
                raise

            idle_limit = max(5.0, (timeout_ms / 1000.0) + 5.0)
            queue_deadline = time.monotonic() + 10 * timeout_ms / 1000.0 + 5.0
            cancel_deadline: Optional[float] = None
            while not pending.event.wait(timeout=0.02):
                is_cancelled = (
                    cancel_sent.is_set()
                    or (cancel_event is not None and cancel_event.is_set())
                    or (secondary_cancel is not None and secondary_cancel.is_set())
                )
                if is_cancelled:
                    _send_cancel()
                    if cancel_deadline is None:
                        cancel_deadline = time.monotonic() + 2.0
                    elif time.monotonic() >= cancel_deadline:
                        raise ConnektError("CONFIRMATION_UNKNOWN", "Hub did not confirm cancellation")
                else:
                    deadline = pending.last_activity + idle_limit if pending.progressed else queue_deadline
                    if time.monotonic() >= deadline:
                        _send_cancel()
                        raise ConnektError("CONFIRMATION_UNKNOWN", "Hub did not confirm the file result")

            if pending.error is not None:
                raise pending.error
            if pending.result is None:
                raise ConnektError("INTERNAL_ERROR", "Missing file transfer receipt")
            return pending.result
        finally:
            with self._lock:
                self._pending_file_sends.pop(call_id, None)

    def _on_message(self, ch: str, listener: Callable[[IncomingMessage], None]) -> Subscription:
        with self._lock:
            self._msg_listeners.setdefault(ch, []).append(listener)

        def _cancel() -> None:
            with self._lock:
                items = self._msg_listeners.get(ch)
                if items and listener in items:
                    items.remove(listener)
                    if not items:
                        del self._msg_listeners[ch]

        return Subscription(_cancel)

    def _on_request(self, ch: str, handler: Callable[[IncomingRequest], PayloadInput]) -> Subscription:
        with self._request_subscription_lock:
            with self._lock:
                previous = self._req_handlers.get(ch)
                if previous is not None and ch.startswith(_FILE_PREFIX):
                    raise ConnektError("INVALID_REQUEST", "File handler already registered")
                self._req_handlers[ch] = handler
                ws = self._ws
                subscription = self._subscription_json()
            if ws is not None:
                try:
                    ws.send_text(subscription)
                except Exception:
                    with self._lock:
                        if previous is None:
                            self._req_handlers.pop(ch, None)
                        else:
                            self._req_handlers[ch] = previous
                    raise

        def _cancel() -> None:
            with self._request_subscription_lock:
                with self._lock:
                    if self._req_handlers.get(ch) is not handler:
                        return
                    del self._req_handlers[ch]
                    cur_ws = self._ws
                    update = self._subscription_json()
                if cur_ws is not None:
                    try:
                        cur_ws.send_text(update)
                    except OSError:
                        pass

        return Subscription(_cancel)

    def _open_stream(self, dst: TargetInput, ch: str, meta: Dict[str, str]) -> OutboundStream:
        wire_dst = _wire_target(dst)
        with self._lock:
            ws = self._ws
            if ws is None:
                raise ConnektError("PEER_OFFLINE", "Control WebSocket is not connected")
            sid = self._stream_seq | 1
            self._stream_seq = ((sid + 2) & 0x7FFFFFFF) | 1
            stream = OutboundStream(self, sid, ch)
            self._outbound_streams[sid] = stream
        try:
            ws.send_text(
                json.dumps(
                    {"action": "stream_open", "stream_id": sid,
                     "dst": wire_dst, "ch": ch, "meta": meta}
                )
            )
        except Exception as exc:
            with self._lock:
                if self._outbound_streams.get(sid) is stream:
                    del self._outbound_streams[sid]
            if isinstance(exc, OSError):
                raise ConnektError("PEER_OFFLINE", f"Control WebSocket write failed: {exc}") from exc
            raise
        return stream

    def _send_stream_chunk(self, stream_id: int, data: bytes) -> None:
        with self._lock:
            ws = self._ws if stream_id in self._outbound_streams else None
        if ws is None:
            raise ConnektError("PEER_OFFLINE", "Control WebSocket is not connected")
        try:
            ws.send_binary(struct.pack(">I", stream_id) + data)
        except OSError as exc:
            raise ConnektError("PEER_OFFLINE", f"Control WebSocket write failed: {exc}") from exc

    def _close_outbound_stream(
        self,
        stream_id: int,
        ok: bool,
        err_code: Optional[str] = None,
        err_msg: Optional[str] = None,
    ) -> None:
        with self._lock:
            if self._outbound_streams.pop(stream_id, None) is None:
                return
            ws = self._ws
        if ws is not None:
            try:
                ws.send_text(
                    json.dumps(
                        {
                            "action": "stream_close",
                            "stream_id": stream_id,
                            "ok": ok,
                            "err_code": err_code,
                            "err_msg": err_msg,
                        }
                    )
                )
            except OSError:
                pass

    def _stream_registration(self, ch: str) -> str:
        registration: Dict[str, Any] = {"action": "register_stream", "ch": ch}
        if self._native_file_receive_supported and ch in self._native_receivers:
            registration["native_file_receive"] = True
        return json.dumps(registration)

    def _on_stream(self, ch: str, handler: Callable[[InboundStream], None],
                   native_file_handler: Optional[Callable[["IncomingFile"], None]] = None) -> Subscription:
        with self._stream_subscription_lock:
            with self._lock:
                previous = self._stream_handlers.get(ch)
                if previous is not None and ch.startswith(_FILE_PREFIX):
                    raise ConnektError("INVALID_REQUEST", "File handler already registered")
                self._stream_handlers[ch] = handler
                if native_file_handler is not None:
                    self._native_receivers[ch] = native_file_handler
                registration = self._stream_registration(ch)
                ws = self._ws
            if ws is not None:
                try:
                    ws.send_text(registration)
                except Exception:
                    with self._lock:
                        self._native_receivers.pop(ch, None)
                        if previous is None:
                            self._stream_handlers.pop(ch, None)
                        else:
                            self._stream_handlers[ch] = previous
                    raise

        def _cancel() -> None:
            with self._stream_subscription_lock:
                with self._lock:
                    if self._stream_handlers.get(ch) is not handler:
                        return
                    del self._stream_handlers[ch]
                    self._native_receivers.pop(ch, None)
                    pending = [item for item in self._pending_file_receives.values() if item.receive_channel == ch]
                    cur_ws = self._ws
                for item in pending:
                    with suppress(OSError, ConnektError):
                        item.cancel_fn()
                if cur_ws is not None:
                    try:
                        cur_ws.send_text(json.dumps({"action": "unregister_stream", "ch": ch}))
                    except OSError:
                        pass

        return Subscription(_cancel)

    def _terminate_inbound_stream(self, stream: InboundStream, err_code: str, err_msg: str) -> None:
        stream_id = stream.stream_id
        with self._lock:
            # A late callback from a previous connection can reuse this ID.
            if self._inbound_streams.get(stream_id) is not stream:
                return
            del self._inbound_streams[stream_id]
            ws = self._ws
        if ws is not None:
            try:
                ws.send_text(
                    json.dumps(
                        {
                            "action": "stream_close",
                            "stream_id": stream_id,
                            "ok": False,
                            "err_code": err_code,
                            "err_msg": err_msg,
                        }
                    )
                )
            except OSError:
                pass

    def _http_json(
        self,
        method: str,
        path: str,
        body: Optional[Dict[str, Any]] = None,
        http_timeout: float = 10.0,
    ) -> Dict[str, Any]:
        url = self._scoped_url(f"{self.base_url}{path}")
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers: Dict[str, str] = {"Content-Type": "application/json"} if data is not None else {}
        if self._token is not None:
            headers["Authorization"] = f"Bearer {self._token}"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=http_timeout) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as e:
            raw = e.read().decode("utf-8", errors="replace")
            fallback = {401: "UNAUTHORIZED", 403: "FORBIDDEN"}.get(e.code, "INTERNAL_ERROR")
            try:
                parsed = json.loads(raw)
            except json.JSONDecodeError:
                parsed = None
            if isinstance(parsed, dict):
                code = str(parsed.get("err_code") or fallback)
                msg = str(parsed.get("err_msg") or parsed.get("error") or f"HTTP {e.code}: {raw}")
                raise ConnektError(code, msg) from e
            raise ConnektError(fallback, f"HTTP {e.code}: {raw}") from e
        except OSError as e:
            if isinstance(getattr(e, "reason", e), (socket.timeout, TimeoutError)):
                raise ConnektError("TIMEOUT", "Timed out waiting for Hub") from e
            raise ConnektError("PEER_OFFLINE", "Cannot reach Hub. Check its address and whether it is running.") from e

    def _warn_callback_error(self, context: str, exc: Exception) -> None:
        _logger.warning("[connekt] %s listener raised: %s", context, exc)

    def _emit_peers(self, snapshot: List[PeerInfo], expected_gen: Optional[int] = None) -> None:
        with self._lock:
            if expected_gen is not None and self._connect_gen != expected_gen:
                return
            listeners = list(self._peers_listeners)
        for fn in listeners:
            try:
                fn(list(snapshot))
            except Exception as exc:
                self._warn_callback_error("on_peers_changed", exc)

    @property
    def message_handler_rejections(self) -> int:
        """Messages omitted from local callbacks after the bounded callback queue filled."""
        with self._lock:
            return self._message_rejections

    def _deliver_messages(self) -> None:
        while True:
            with self._lock:
                if not self._ready_messages:
                    self._message_workers -= 1
                    return
                key = self._ready_messages.popleft()
                queue = self._messages[key]
                incoming, any_listeners, ch_listeners = queue.popleft()
                self._message_bytes -= len(incoming.bytes)
                self._message_count -= 1
            for label, listeners in (("on_any_message", any_listeners), (f"on_message({incoming.channel})", ch_listeners)):
                for fn in listeners:
                    try:
                        fn(incoming)
                    except Exception as exc:
                        self._warn_callback_error(label, exc)
            with self._lock:
                if self._messages.get(key) is queue:
                    if queue:
                        self._ready_messages.append(key)
                    else:
                        del self._messages[key]

    def _dispatch_file_offer(self, msg: Dict[str, Any], expected_gen: Optional[int]) -> None:
        from ._files import _NativeIncomingFile, _valid_name, _valid_count, _valid_meta
        call, channel = msg.get("call_id"), msg.get("ch")
        if not isinstance(call, str) or not call or not isinstance(channel, str):
            return
        key = _FILE_PREFIX + channel
        with self._lock:
            ws = self._ws
            if (ws is None or not self._native_file_receive_supported or call in self._pending_file_receives
                    or (expected_gen is not None and expected_gen != self._connect_gen)):
                return
            handler = self._native_receivers.get(key)
            def send(action: str, **fields: Any) -> None:
                with self._lock:
                    if self._ws is not ws or self._pending_file_receives.get(call) is not pending:
                        raise ConnektError("PEER_OFFLINE", "File offer is no longer active")
                ws.send_text(json.dumps({"action": action, "call_id": call, **fields}))

            cancel_sent = False

            def cancel_receive() -> None:
                nonlocal cancel_sent
                with self._lock:
                    if (
                        cancel_sent
                        or pending.confirming
                        or pending.event.is_set()
                        or self._ws is not ws
                        or self._pending_file_receives.get(call) is not pending
                    ):
                        return
                    cancel_sent = True
                with suppress(OSError, ConnektError):
                    ws.send_text(json.dumps({"action": "file_receive_cancel", "call_id": call}))

            pending = _PendingFileTransfer(call, msg.get("src"), msg.get("id"), msg.get("name"), None,
                                           cancel_receive)
            pending.receive_channel = key
            self._pending_file_receives[call] = pending
        if (not handler or not isinstance(msg.get("src"), str) or not isinstance(msg.get("id"), str)
                or not _valid_name(msg.get("name")) or not _valid_meta(msg.get("meta", {}))
                or (msg.get("size") is not None and not _valid_count(msg["size"]))):
            with suppress(OSError, ConnektError):
                send("file_decide", reason="Invalid or unhandled file offer")
            return
        offer = _NativeIncomingFile(msg, pending, send)
        def invoke() -> None:
            try:
                handler(offer)
            except Exception as exc:
                self._warn_callback_error("on_file", exc)
            finally:
                with suppress(ConnektError, OSError):
                    offer.reject("File not accepted")

        threading.Thread(target=invoke, name="connekt-file-offer", daemon=True).start()

    def _handle_event(self, msg: Dict[str, Any], expected_gen: Optional[int] = None) -> None:
        event = msg.get("event")
        if event == "error":
            # Registration errors arrive after on_request/on_stream has returned.
            err_code = str(msg.get("err_code", "ERROR"))
            err_msg = str(msg.get("err_msg", "Control action failed"))
            if err_code == "INVALID_REQUEST" and err_msg.removeprefix("invalid control JSON: ").split(",", 1)[0] == "unknown variant `file_send`":
                _logger.debug("%s: %s", err_code, err_msg)
                with self._lock:
                    if expected_gen is not None and self._connect_gen != expected_gen:
                        return
                    self._native_file_send_supported = False
                    unprogressed = [
                        p for p in self._pending_file_sends.values() if not p.progressed
                    ]
                    for p in unprogressed:
                        self._pending_file_sends.pop(p.call_id, None)
                err = ConnektError("INVALID_REQUEST", err_msg)
                for p in unprogressed:
                    p.error = err
                    p.event.set()
            else:
                _logger.warning("%s: %s", err_code, err_msg)
        elif event == "request_result":
            call_id = msg.get("call_id")
            if isinstance(call_id, str):
                with self._lock:
                    if expected_gen is not None and self._connect_gen != expected_gen:
                        return
                    pending = self._pending_requests.pop(call_id, None)
                if pending is not None:
                    if msg.get("ok"):
                        pending.result = _decode_inbound(
                            str(msg.get("payload", "")),
                            str(msg.get("payload_encoding", "utf8")),
                        )
                    else:
                        pending.error = ConnektError(
                            str(msg.get("err_code") or "INTERNAL_ERROR"),
                            str(msg.get("err_msg") or "request failed"),
                        )
                    pending.event.set()
        elif event == "file_offer":
            self._dispatch_file_offer(msg, expected_gen)
        elif event in ("file_progress", "file_receive_progress"):
            call_id = msg.get("call_id")
            if isinstance(call_id, str):
                data = msg.get("progress") if isinstance(msg.get("progress"), dict) else msg
                stage = str(data.get("stage", "sending")).lower()
                with self._lock:
                    if expected_gen is not None and self._connect_gen != expected_gen:
                        return
                    operations = self._pending_file_sends if event == "file_progress" else self._pending_file_receives
                    pending_file = operations.get(call_id)
                    if pending_file is not None:
                        pending_file.last_activity = time.monotonic()
                        if stage != "queued":
                            pending_file.progressed = True
                        if stage in ("confirming", "saved"):
                            pending_file.confirming = True
                if pending_file is not None:
                    from ._files import FileProgress, FileSegment, PathTransferStats
                    if pending_file.on_progress is not None:
                        peer_id = str(data.get("peer_id") or pending_file.dst)
                        sent_bytes = int(data.get("bytes", 0))
                        total_raw = data.get("total_bytes")
                        total_bytes = (
                            int(total_raw)
                            if isinstance(total_raw, int) and not isinstance(total_raw, bool)
                            else None
                        )
                        resumed_bytes = int(data.get("resumed_bytes", 0))
                        by_path: Dict[str, PathTransferStats] = {}
                        raw_by_path = data.get("by_path")
                        if isinstance(raw_by_path, dict):
                            for k, v in raw_by_path.items():
                                if isinstance(v, dict):
                                    by_path[str(k)] = PathTransferStats(
                                        bytes=int(v.get("bytes", 0)),
                                        bytes_per_sec=int(v.get("bytes_per_sec", 0)),
                                    )
                        segments: List[FileSegment] = []
                        raw_segments = data.get("segments")
                        if isinstance(raw_segments, list):
                            for item in raw_segments:
                                if isinstance(item, dict):
                                    segments.append(
                                        FileSegment(
                                            start=int(item.get("start", 0)),
                                            end=int(item.get("end", 0)),
                                            transport=str(item.get("transport", "")),
                                            state=str(item.get("state", "done")).lower(),
                                        )
                                    )
                        cancel_fn = pending_file.cancel_fn if stage in ("queued", "sending") else None
                        progress = FileProgress(
                            peer_id=peer_id,
                            stage=stage,
                            bytes=sent_bytes,
                            total_bytes=total_bytes,
                            resumed_bytes=resumed_bytes,
                            by_path=by_path,
                            segments=segments,
                            _cancel=cancel_fn,
                        )
                        with suppress(Exception):
                            pending_file.on_progress(progress)
        elif event in ("file_send_result", "file_receive_result"):
            call_id = msg.get("call_id")
            if isinstance(call_id, str):
                with self._lock:
                    if expected_gen is not None and self._connect_gen != expected_gen:
                        return
                    operations = self._pending_file_sends if event == "file_send_result" else self._pending_file_receives
                    pending_file = operations.pop(call_id, None)
                if pending_file is not None:
                    if msg.get("ok"):
                        from ._files import FileReceipt
                        raw_rcpt = msg.get("receipt") if isinstance(msg.get("receipt"), dict) else msg
                        pending_file.result = FileReceipt(
                            id=str(raw_rcpt.get("id", pending_file.file_id)),
                            name=str(raw_rcpt.get("name", pending_file.name)),
                            size=int(raw_rcpt.get("size", 0)),
                            sha256=str(raw_rcpt.get("sha256", "")),
                        )
                    else:
                        raw_code = str(msg.get("err_code") or "INTERNAL_ERROR")
                        code = _normalize_file_error_code(raw_code)
                        err_msg = str(msg.get("err_msg") or "File transfer failed")
                        if event == "file_send_result" and raw_code == "FORBIDDEN" and not pending_file.progressed and err_msg.lower() in (
                            "native file_send is loopback-only", "native file_send disabled", "remote control client cannot use file_send",
                        ):
                            with self._lock:
                                self._native_file_send_supported = False
                        pending_file.error = ConnektError(code, err_msg)
                    pending_file.event.set()
        elif event == "pairing_requests_status":
            if not msg.get("ok"):
                _logger.warning(
                    "%s: %s",
                    msg.get("err_code", "ERROR"),
                    msg.get("err_msg", "Pairing request registration failed"),
                )
        elif event == "pairing_request":
            raw = msg.get("request")
            if isinstance(raw, dict) and isinstance(raw.get("id"), str):
                req_id = raw["id"]
                req = IncomingPairingRequest(
                    id=req_id,
                    peer_id=str(raw.get("peer_id", "")),
                    device_id=str(raw.get("device_id", "")),
                    package_name=str(raw.get("package_name", "")),
                    app_name=str(raw.get("app_name", "")),
                    process_name=str(raw.get("process_name", "")),
                    platform=str(raw.get("platform", "")),
                    model=str(raw.get("model", "")),
                    verification_code=str(raw.get("verification_code", "")),
                    expires_at_ms=int(raw.get("expires_at_ms", 0)),
                    _approve_fn=lambda rid=req_id: self._respond_pairing_request(rid, True),
                    _reject_fn=lambda rid=req_id: self._respond_pairing_request(rid, False),
                )
                with self._lock:
                    if expected_gen is not None and self._connect_gen != expected_gen:
                        return
                    listeners = list(self._pairing_request_listeners)
                for fn in listeners:
                    try:
                        fn(req)
                    except Exception as exc:
                        self._warn_callback_error("on_pairing_request", exc)
        elif event == "peer_online":
            peer = PeerInfo.from_dict(msg["peer"])
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                self._peers = [p for p in self._peers if p.peer_id != peer.peer_id] + [peer]
                snapshot = list(self._peers)
            self._emit_peers(snapshot)
        elif event == "peer_updated":
            peer = PeerInfo.from_dict(msg["peer"])
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                self._peers = [peer if p.peer_id == peer.peer_id else p for p in self._peers]
                snapshot = list(self._peers)
            self._emit_peers(snapshot)
        elif event == "peer_offline":
            peer_id = str(msg.get("peer_id", ""))
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                self._peers = [p for p in self._peers if p.peer_id != peer_id]
                snapshot = list(self._peers)
            self._emit_peers(snapshot)
        elif event == "message":
            enc = str(msg.get("payload_encoding", "utf8"))
            payload = _decode_inbound(str(msg.get("payload", "")), enc)
            incoming = IncomingMessage(
                src=str(msg.get("src", "")),
                dst=str(msg.get("dst", "")),
                channel=str(msg.get("ch", "")),
                payload=payload,
                ts_ms=int(msg.get("ts_ms", 0)),
            )
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                any_listeners = list(self._any_msg_listeners)
                ch_listeners = list(self._msg_listeners.get(incoming.channel, []))
                if not any_listeners and not ch_listeners:
                    return
                if self._message_count >= 1024 or self._message_bytes + len(incoming.bytes) > 16 * 1024 * 1024:
                    self._message_rejections += 1
                    return
                # Global observers retain arrival order. Channel-only subscribers
                # can run independently, with order preserved per sender/channel.
                key = (self._connect_gen,) if any_listeners else (self._connect_gen, incoming.src, incoming.channel)
                queue = self._messages.get(key)
                if queue is None:
                    queue = self._messages[key] = deque()
                    self._ready_messages.append(key)
                queue.append((incoming, any_listeners, ch_listeners))
                self._message_count += 1
                self._message_bytes += len(incoming.bytes)
                start = bool(self._ready_messages) and self._message_workers < 4
                if start:
                    self._message_workers += 1
            if start:
                threading.Thread(target=self._deliver_messages, daemon=True).start()
        elif event == "request":
            enc = str(msg.get("payload_encoding", "utf8"))
            payload = _decode_inbound(str(msg.get("payload", "")), enc)
            incoming_req = IncomingRequest(
                req_id=int(msg.get("req_id", 0)),
                src=str(msg.get("src", "")),
                channel=str(msg.get("ch", "")),
                payload=payload,
                ts_ms=int(msg.get("ts_ms", 0)),
            )
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                handler = self._req_handlers.get(incoming_req.channel)
                ws = self._ws
                accepted = handler is not None and ws is not None and self._request_slots.acquire(blocking=False)
                if accepted:
                    self._request_stops.add(incoming_req.cancelled)
            if handler is not None and ws is not None:
                if not accepted:
                    ws.send_text(json.dumps({"action": "respond", "req_id": incoming_req.req_id, "dst": incoming_req.src,
                                             "ch": incoming_req.channel, "ok": False, "err_code": "QUEUE_FULL",
                                             "err_msg": "Too many active request handlers"}))
                    return

                def run_request() -> None:
                    try:
                        self._run_request_handler(ws, handler, incoming_req)
                    finally:
                        with self._lock:
                            self._request_stops.discard(incoming_req.cancelled)
                        self._request_slots.release()

                threading.Thread(target=run_request, daemon=True).start()
        elif event == "stream_open":
            sid = msg.get("stream_id")
            if not isinstance(sid, int) or sid <= 0 or sid % 2:
                return
            src = str(msg.get("src", ""))
            ch = str(msg.get("ch", ""))
            meta = dict(msg.get("meta") or {})
            stream = InboundStream(self, sid, src, ch, meta)
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                self._inbound_streams[sid] = stream
                handler = self._stream_handlers.get(ch)
            if handler is None:
                stream.reject(f"no stream handler registered for channel '{ch}'")
                return

            if not self._stream_slots.acquire(blocking=False):
                stream.reject("Too many active stream handlers")
                return

            def _run_stream() -> None:
                try:
                    handler(stream)
                except Exception as exc:
                    self._warn_callback_error(f"on_stream({ch})", exc)
                    if not stream.is_finished:
                        stream.cancel("stream handler raised")
                finally:
                    try:
                        if not stream.is_finished:
                            stream.cancel("stream handler returned before EOF")
                    finally:
                        self._stream_slots.release()

            threading.Thread(target=_run_stream, daemon=True).start()
        elif event == "stream_close":
            sid = int(msg.get("stream_id", 0))
            ok = bool(msg.get("ok", True))
            err_code = msg.get("err_code")
            err_msg = msg.get("err_msg")
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                inbound = self._inbound_streams.pop(sid, None) if sid % 2 == 0 else None
                outbound = self._outbound_streams.pop(sid, None) if sid % 2 and not ok else None
            if inbound is not None:
                inbound._push_close(ok, err_code, err_msg)
            elif outbound is not None:
                outbound._on_remote_close(err_code or "INTERNAL_ERROR", err_msg or "stream error")

    def _run_request_handler(
        self,
        ws: SimpleWebSocket,
        handler: Callable[[IncomingRequest], PayloadInput],
        req: IncomingRequest,
    ) -> None:
        try:
            if req.cancelled.is_set():
                return
            result = handler(req)
            if req.cancelled.is_set():
                return
            enc, raw = _encode_outbound(result)
            try:
                ws.send_text(
                    json.dumps(
                        {
                            "action": "respond",
                            "req_id": req.req_id,
                            "dst": req.src,
                            "ch": req.channel,
                            "ok": True,
                            "payload_encoding": enc,
                            "payload": raw,
                        }
                    )
                )
            except OSError:
                pass
        except Exception as exc:
            code = exc.code if isinstance(exc, ConnektError) else "HANDLER_ERROR"
            try:
                ws.send_text(
                    json.dumps(
                        {
                            "action": "respond",
                            "req_id": req.req_id,
                            "dst": req.src,
                            "ch": req.channel,
                            "ok": False,
                            "err_code": code,
                            "err_msg": str(exc),
                        }
                    )
                )
            except OSError:
                pass
