"""High-level Python client for connekt-hub with the same orthogonal API as Android and TS SDKs.

- Root `ConnektClient`: `connect`, `close`, `health`, `peers`, `refresh_peers`, `on_peers_changed`,
  `subscribe_filter`, `channel(name)`, and `on_any_message`
- Channel `ConnektChannel`: `send_to`, `broadcast`, `request_to`, `open_stream`, `on_message`, `on_request`, `on_stream`
- Unified `Payload` (`.bytes`, `.text`, `.json()`), `Target.ALL`, and `Subscription.cancel()`
"""

import base64
from collections import deque
import json
import logging
import socket
import struct
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass
from typing import Any, Callable, Deque, Dict, Iterator, List, Optional, Sequence, Tuple, Union

from ._ws import OPCODE_BINARY, OPCODE_TEXT, SimpleWebSocket, WebSocketUpgradeError

_logger = logging.getLogger("connekt")


class Target:
    """Well-known routing destinations."""

    PC: str = "pc"
    ALL: str = "*"


TargetInput = Union[str, Sequence[str]]


class Payload:
    """Unified immutable data carrier wrapping raw bytes with UTF-8 and JSON helpers."""

    def __init__(self, data: bytes, encoding: str = "base64", text: Optional[str] = None) -> None:
        self._bytes = data
        self.encoding = encoding
        self._text = text

    @property
    def bytes(self) -> bytes:
        return self._bytes

    @property
    def text(self) -> str:
        if self._text is None:
            self._text = self._bytes.decode("utf-8", errors="replace")
        return self._text

    def json(self) -> Any:
        return json.loads(self.text)

    def __len__(self) -> int:
        return len(self._bytes)

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Payload) and self._bytes == other._bytes

    def __repr__(self) -> str:
        return f"Payload(size={len(self._bytes)}, encoding={self.encoding!r})"

    @classmethod
    def of(cls, value: "PayloadInput") -> "Payload":
        if isinstance(value, Payload):
            return value
        if isinstance(value, str):
            return cls(value.encode("utf-8"), encoding="utf8", text=value)
        return cls(value, encoding="base64")


Payload.EMPTY = Payload(b"", encoding="utf8", text="")  # type: ignore[attr-defined]

PayloadInput = Union[str, bytes, Payload]


class ConnektError(Exception):
    """Error raised when a daemon or remote peer operation fails."""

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
    req_id: int
    src: str
    channel: str
    payload: Payload
    ts_ms: int

    @property
    def text(self) -> str:
        return self.payload.text

    @property
    def bytes(self) -> bytes:
        return self.payload.bytes


class Subscription:
    """Cancellable subscription handle."""

    def __init__(self, cancel_fn: Callable[[], None]) -> None:
        self._cancel_fn = cancel_fn
        self._cancelled = False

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


DEFAULT_STREAM_CHUNK_SIZE = 64 * 1024
DEFAULT_MAX_INBOUND_STREAM_BUFFER_CHUNKS = 256
DEFAULT_MAX_INBOUND_STREAM_BUFFER_BYTES = 16 * 1024 * 1024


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

    def __init__(self, client: "ConnektClient", stream_id: int, channel: str) -> None:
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
        client: "ConnektClient",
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
    """Sends messages, requests, and streams on one PC control channel."""

    def __init__(self, client: "ConnektClient", name: str) -> None:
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

    def on_message(self, listener: Callable[[IncomingMessage], None]) -> Subscription:
        """Subscribes to incoming DATA messages on this channel. Call `cancel()` to unregister."""
        return self._client._on_message(self.name, listener)

    def on_request(self, handler: Callable[[IncomingRequest], PayloadInput]) -> Subscription:
        """Replies to device requests only on the connection that received them."""
        return self._client._on_request(self.name, handler)

    def on_stream(self, handler: Callable[[InboundStream], None]) -> Subscription:
        """Registers a handler for incoming streams on this channel. Call `cancel()` to unregister."""
        return self._client._on_stream(self.name, handler)


class ConnektClient:
    """Zero-dependency client for `connekt-hub` (HTTP REST + background Control WebSocket)."""

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:9527",
        default_timeout_ms: int = 5000,
        token: Optional[str] = None,
        app_id: Optional[str] = None,
    ) -> None:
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
        self._peers_listeners: List[Callable[[List[PeerInfo]], None]] = []

    def __enter__(self) -> "ConnektClient":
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

    def _begin_connect_attempt(self) -> int:
        superseded_err = ConnektError(
            "CLOSED",
            "ConnektClient connect attempt was superseded by a newer connect()",
        )
        with self._lock:
            self._connect_gen += 1
            gen = self._connect_gen
            old_ws = self._ws
            old_thread = self._reader_thread
            self._ws = None
            self._reader_thread = None
            out_streams = list(self._outbound_streams.values())
            in_streams = list(self._inbound_streams.values())
            self._outbound_streams.clear()
            self._inbound_streams.clear()
            pending_cancels = list(self._pending_connect_cancels.values())
            self._pending_connect_cancels.clear()
            in_flight_sockets = list(self._in_flight_ws.values())
            self._in_flight_ws.clear()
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
                    raise ConnektError("CLOSED", "ConnektClient closed during connect handshake")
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
                raise ConnektError("CLOSED", "ConnektClient closed during connect handshake")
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
            raise ConnektError("CLOSED", "ConnektClient closed during connect handshake")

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
            registered: set[str] = set()
            advertised: Optional[str] = None
            while True:
                with self._lock:
                    if self._connect_gen != gen or self._reader_thread is not threading.current_thread():
                        raise ConnektError("CLOSED", "ConnektClient closed during connect handshake")
                    desired = set(self._stream_handlers)
                    subscription = self._subscription_json()
                    if desired == registered and subscription == advertised:
                        self._in_flight_ws.pop(gen, None)
                        self._ws = ws
                        return
                if time.monotonic() >= deadline:
                    raise ConnektError("TIMEOUT", "Timed out registering control handlers")
                if subscription != advertised:
                    ws.send_text(subscription)
                    advertised = subscription
                for ch in registered - desired:
                    ws.send_text(json.dumps({"action": "unregister_stream", "ch": ch}))
                for ch in desired - registered:
                    ws.send_text(json.dumps({"action": "register_stream", "ch": ch}))
                registered = desired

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
                    if self._ws is ws:
                        self._ws = None
                        out_streams = list(self._outbound_streams.values())
                        in_streams = list(self._inbound_streams.values())
                        self._outbound_streams.clear()
                        self._inbound_streams.clear()
                    else:
                        out_streams = []
                        in_streams = []
                    if self._reader_thread is threading.current_thread():
                        self._reader_thread = None
                for s in out_streams:
                    s._on_remote_close("PEER_OFFLINE", "Control WebSocket closed")
                for s in in_streams:
                    s._push_close(False, "PEER_OFFLINE", "Control WebSocket closed")
                ws.close()

        thread = threading.Thread(target=_read_loop, name="connekt-control-ws", daemon=True)
        try:
            with self._lock:
                if self._connect_gen != gen:
                    raise ConnektError("CLOSED", "ConnektClient closed during connect handshake")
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
                raise ConnektError("CLOSED", "ConnektClient closed during connect")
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
            else:
                out_streams = []
                in_streams = []
            if thread is None or self._reader_thread is thread:
                if thread is None:
                    thread = self._reader_thread
                self._reader_thread = None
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
        close_err = ConnektError("CLOSED", "ConnektClient closed during connect")
        with self._lock:
            self._connect_gen += 1
            ws = self._ws
            thread = self._reader_thread
            self._ws = None
            self._reader_thread = None
            out_streams = list(self._outbound_streams.values())
            in_streams = list(self._inbound_streams.values())
            self._outbound_streams.clear()
            self._inbound_streams.clear()
            pending_cancels = list(self._pending_connect_cancels.values())
            self._pending_connect_cancels.clear()
            in_flight_sockets = list(self._in_flight_ws.values())
            self._in_flight_ws.clear()
        self._finish_teardown(
            ws,
            thread,
            out_streams,
            in_streams,
            pending_cancels,
            in_flight_sockets,
            close_err,
        )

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
                self._req_handlers[ch] = handler
                ws = self._ws
                subscription = self._subscription_json()
            if ws is not None:
                ws.send_text(subscription)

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
                    {"action": "stream_open", "strict_stream_ids": True, "stream_id": sid,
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

    def _on_stream(self, ch: str, handler: Callable[[InboundStream], None]) -> Subscription:
        with self._stream_subscription_lock:
            with self._lock:
                self._stream_handlers[ch] = handler
                ws = self._ws
            if ws is not None:
                ws.send_text(json.dumps({"action": "register_stream", "ch": ch}))

        def _cancel() -> None:
            with self._stream_subscription_lock:
                with self._lock:
                    if self._stream_handlers.get(ch) is not handler:
                        return
                    del self._stream_handlers[ch]
                    cur_ws = self._ws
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

    def _emit_peers(self, snapshot: List[PeerInfo]) -> None:
        with self._lock:
            listeners = list(self._peers_listeners)
        for fn in listeners:
            try:
                fn(list(snapshot))
            except Exception as exc:
                self._warn_callback_error("on_peers_changed", exc)

    def _handle_event(self, msg: Dict[str, Any], expected_gen: Optional[int] = None) -> None:
        event = msg.get("event")
        if event == "error":
            # Registration errors arrive after on_request/on_stream has returned.
            _logger.warning("%s: %s", msg.get("err_code", "ERROR"), msg.get("err_msg", "Control action failed"))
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
            for fn in any_listeners:
                try:
                    fn(incoming)
                except Exception as exc:
                    self._warn_callback_error("on_any_message", exc)
            for fn in ch_listeners:
                try:
                    fn(incoming)
                except Exception as exc:
                    self._warn_callback_error(f"on_message({incoming.channel})", exc)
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
            if handler is not None and ws is not None:
                threading.Thread(
                    target=self._run_request_handler,
                    args=(ws, handler, incoming_req),
                    daemon=True,
                ).start()
        elif event == "stream_open":
            sid = int(msg.get("stream_id", 0))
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

            def _run_stream() -> None:
                try:
                    handler(stream)
                except Exception as exc:
                    self._warn_callback_error(f"on_stream({ch})", exc)
                    if not stream.is_finished:
                        stream.cancel("stream handler raised")
                finally:
                    if not stream.is_finished:
                        stream.cancel("stream handler returned before EOF")

            threading.Thread(target=_run_stream, daemon=True).start()
        elif event == "stream_close":
            sid = int(msg.get("stream_id", 0))
            ok = bool(msg.get("ok", True))
            err_code = msg.get("err_code")
            err_msg = msg.get("err_msg")
            with self._lock:
                if expected_gen is not None and self._connect_gen != expected_gen:
                    return
                if ok:
                    inbound = self._inbound_streams.pop(sid, None)
                    outbound = None
                elif (sid & 1) == 1:
                    outbound = self._outbound_streams.pop(sid, None)
                    inbound = self._inbound_streams.pop(sid, None) if outbound is None else None
                else:
                    inbound = self._inbound_streams.pop(sid, None)
                    outbound = self._outbound_streams.pop(sid, None) if inbound is None else None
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
            result = handler(req)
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
