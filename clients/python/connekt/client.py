"""High-level Python client for connekt-hub with the same orthogonal API as Android and TS SDKs.

- Root `ConnektClient`: `connect`, `close`, `health`, `peers`, `refresh_peers`, `on_peers_changed`,
  `subscribe_filter`, `channel(name)`, and `on_any_message`
- Channel `ConnektChannel`: `send`, `request`, `on_message`, `on_request`
- Unified `Payload` (`.bytes`, `.text`, `.json()`), `Target.ALL`, and `Subscription.cancel()`
"""

import base64
from collections import deque
import json
import struct
import threading
import urllib.error
import urllib.request
from dataclasses import dataclass
from typing import Any, Callable, Deque, Dict, Iterator, List, Optional, Sequence, Tuple, Union

from ._ws import OPCODE_BINARY, OPCODE_TEXT, SimpleWebSocket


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


def _to_raw_bytes(value: PayloadInput) -> bytes:
    if isinstance(value, Payload):
        return value.bytes
    if isinstance(value, bytes):
        return value
    return value.encode("utf-8")


class OutboundStream:
    """Sender handle for a 0-RTT unidirectional outbound stream over binary Control WS frames."""

    def __init__(self, client: "ConnektClient", stream_id: int, channel: str) -> None:
        self._client = client
        self.stream_id = stream_id
        self.channel = channel
        self._closed = False
        self._remote_error: Optional[ConnektError] = None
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
        raw = _to_raw_bytes(data)
        with self._lock:
            if self._closed:
                raise self._remote_error or ConnektError("STREAM_CANCELLED", "Stream is already closed")
        for offset in range(0, len(raw), DEFAULT_STREAM_CHUNK_SIZE):
            with self._lock:
                if self._closed:
                    raise self._remote_error or ConnektError("STREAM_CANCELLED", "Stream closed mid-write")
            self._client._send_stream_chunk(
                self.stream_id, raw[offset : offset + DEFAULT_STREAM_CHUNK_SIZE]
            )

    def try_write(self, data: PayloadInput) -> bool:
        try:
            self.write(data)
            return True
        except ConnektError:
            return False

    def close(self) -> None:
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
        max_buffered_chunks: int = 64,
    ) -> None:
        self._client = client
        self.stream_id = stream_id
        self.src = src
        self.channel = channel
        self.meta = dict(meta)
        self._max_buffered = max(1, max_buffered_chunks)
        self._chunks: Deque[Payload] = deque()
        self._closed = False
        self._cancelled = False
        self._error: Optional[ConnektError] = None
        self._lock = threading.Lock()
        self._cond = threading.Condition(self._lock)

    @property
    def is_finished(self) -> bool:
        with self._lock:
            return self._closed

    def _push_chunk(self, data: bytes) -> None:
        with self._cond:
            while len(self._chunks) >= self._max_buffered and not self._closed:
                self._cond.wait()
            if self._closed:
                return
            self._chunks.append(Payload(data, encoding="base64"))
            self._cond.notify_all()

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
            self._cond.notify_all()
        self._client._terminate_inbound_stream(self.stream_id, "STREAM_REJECTED", reason)

    def cancel(self, reason: str = "cancelled") -> None:
        with self._cond:
            if self._closed:
                return
            self._closed = True
            self._cancelled = True
            self._chunks.clear()
            self._cond.notify_all()
        self._client._terminate_inbound_stream(self.stream_id, "STREAM_CANCELLED", reason)

    def __iter__(self) -> Iterator[Payload]:
        try:
            while True:
                with self._cond:
                    while not self._chunks and not self._closed:
                        self._cond.wait()
                    if self._cancelled:
                        return
                    if self._chunks:
                        item = self._chunks.popleft()
                        self._cond.notify_all()
                    elif self._error is not None:
                        raise self._error
                    else:
                        return
                yield item
        finally:
            if not self.is_finished:
                self.cancel("iterator exited before EOF")


class ConnektChannel:
    """Channel-scoped handle exposing send, request, open_stream, on_message, on_request, on_stream."""

    def __init__(self, client: "ConnektClient", name: str) -> None:
        self._client = client
        self.name = name

    def send(self, to: TargetInput, data: PayloadInput) -> int:
        """Sends unidirectional DATA to `to` (a single `peer_id`, a sequence of peers, or `Target.ALL`)."""
        return self._client._send(to, self.name, data)

    def request(
        self,
        to: str,
        data: PayloadInput = "",
        timeout_ms: Optional[int] = None,
    ) -> Payload:
        """Sends a REQ command to `to` and returns a unified `Payload` response."""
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
        """Registers a handler for Android-initiated REQ frames on this channel."""
        return self._client._on_request(self.name, handler)

    def on_stream(self, handler: Callable[[InboundStream], None]) -> Subscription:
        """Registers a handler for incoming streams on this channel. Call `cancel()` to unregister."""
        return self._client._on_stream(self.name, handler)


class ConnektClient:
    """Zero-dependency client for `connekt-hub` (HTTP REST + background Control WebSocket)."""

    def __init__(self, base_url: str = "http://127.0.0.1:9527", default_timeout_ms: int = 5000) -> None:
        self.base_url = base_url.rstrip("/")
        self.default_timeout_ms = default_timeout_ms

        self._lock = threading.Lock()
        self._ws: Optional[SimpleWebSocket] = None
        self._reader_thread: Optional[threading.Thread] = None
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

    def connect(self, timeout: float = 5.0) -> None:
        """Connects the real-time `/api/v1/control` WebSocket and waits for initial peer_list."""
        ws_url = self.base_url.replace("https://", "wss://").replace("http://", "ws://") + "/api/v1/control"
        ws = SimpleWebSocket.connect(ws_url, timeout=timeout)
        ready_event = threading.Event()
        with self._lock:
            self._ws = ws
            registered_stream_chs = list(self._stream_handlers.keys())
        for ch in registered_stream_chs:
            ws.send_text(json.dumps({"action": "register_stream", "ch": ch}))

        def _read_loop() -> None:
            try:
                while True:
                    item = ws.recv()
                    if item is None:
                        break
                    opcode, raw = item
                    if opcode == OPCODE_BINARY:
                        if len(raw) >= 4:
                            sid = struct.unpack(">I", raw[:4])[0]
                            with self._lock:
                                inbound = self._inbound_streams.get(sid)
                            if inbound is not None:
                                inbound._push_chunk(raw[4:])
                        continue
                    if opcode != OPCODE_TEXT:
                        continue
                    msg = json.loads(raw.decode("utf-8"))
                    if msg.get("event") == "peer_list":
                        parsed = [PeerInfo.from_dict(p) for p in msg.get("peers", [])]
                        with self._lock:
                            self._peers = parsed
                        ready_event.set()
                        self._emit_peers(parsed)
                    else:
                        self._handle_event(msg)
            finally:
                ready_event.set()
                with self._lock:
                    if self._ws is ws:
                        self._ws = None
                    out_streams = list(self._outbound_streams.values())
                    in_streams = list(self._inbound_streams.values())
                    self._outbound_streams.clear()
                    self._inbound_streams.clear()
                for s in out_streams:
                    s._on_remote_close("PEER_OFFLINE", "Control WebSocket closed")
                for s in in_streams:
                    s._push_close(False, "PEER_OFFLINE", "Control WebSocket closed")

        thread = threading.Thread(target=_read_loop, name="connekt-control-ws", daemon=True)
        self._reader_thread = thread
        thread.start()
        if not ready_event.wait(timeout=timeout):
            ws.close()
            raise ConnektError("TIMEOUT", "Timed out waiting for initial peer_list from daemon")

    def close(self) -> None:
        with self._lock:
            ws = self._ws
            self._ws = None
        if ws is not None:
            ws.close()

    def health(self) -> Dict[str, Any]:
        return self._http_json("GET", "/api/v1/health")

    def refresh_peers(self) -> List[PeerInfo]:
        """Fetches the latest online peer snapshot via HTTP REST and updates `peers`."""
        resp = self._http_json("GET", "/api/v1/peers")
        peers = [PeerInfo.from_dict(p) for p in resp.get("peers", [])]
        with self._lock:
            self._peers = peers
        return peers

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

    def subscribe_filter(
        self,
        channels: Optional[List[str]] = None,
        peers: Optional[List[str]] = None,
    ) -> None:
        """Applies an optional server-side subscription filter on the active Control WebSocket."""
        with self._lock:
            ws = self._ws
        if ws is None:
            raise ConnektError("INTERNAL_ERROR", "Control WebSocket is not connected")
        ws.send_text(
            json.dumps(
                {
                    "action": "subscribe",
                    "channels": channels or [],
                    "peers": peers or [],
                }
            )
        )

    def _send(self, dst: TargetInput, ch: str, value: PayloadInput) -> int:
        enc, raw = _encode_outbound(value)
        wire_dst: Union[str, List[str]] = dst if isinstance(dst, str) else list(dst)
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

        return Subscription(_cancel)

    def _on_request(self, ch: str, handler: Callable[[IncomingRequest], PayloadInput]) -> Subscription:
        with self._lock:
            self._req_handlers[ch] = handler

        def _cancel() -> None:
            with self._lock:
                if self._req_handlers.get(ch) is handler:
                    del self._req_handlers[ch]

        return Subscription(_cancel)

    def _open_stream(self, dst: TargetInput, ch: str, meta: Dict[str, str]) -> OutboundStream:
        wire_dst: Union[str, List[str]] = dst if isinstance(dst, str) else list(dst)
        with self._lock:
            ws = self._ws
            if ws is None:
                raise ConnektError("PEER_OFFLINE", "Control WebSocket is not connected")
            sid = self._stream_seq | 1
            self._stream_seq = ((sid + 2) & 0x7FFFFFFF) | 1
            stream = OutboundStream(self, sid, ch)
            self._outbound_streams[sid] = stream
        ws.send_text(
            json.dumps(
                {"action": "stream_open", "stream_id": sid, "dst": wire_dst, "ch": ch, "meta": meta}
            )
        )
        return stream

    def _send_stream_chunk(self, stream_id: int, data: bytes) -> None:
        with self._lock:
            ws = self._ws
        if ws is None:
            raise ConnektError("PEER_OFFLINE", "Control WebSocket is not connected")
        ws.send_binary(struct.pack(">I", stream_id) + data)

    def _close_outbound_stream(
        self,
        stream_id: int,
        ok: bool,
        err_code: Optional[str] = None,
        err_msg: Optional[str] = None,
    ) -> None:
        with self._lock:
            self._outbound_streams.pop(stream_id, None)
            ws = self._ws
        if ws is not None:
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

    def _on_stream(self, ch: str, handler: Callable[[InboundStream], None]) -> Subscription:
        with self._lock:
            self._stream_handlers[ch] = handler
            ws = self._ws
        if ws is not None:
            ws.send_text(json.dumps({"action": "register_stream", "ch": ch}))

        def _cancel() -> None:
            with self._lock:
                if self._stream_handlers.get(ch) is handler:
                    del self._stream_handlers[ch]
                    cur_ws = self._ws
                else:
                    cur_ws = None
            if cur_ws is not None:
                cur_ws.send_text(json.dumps({"action": "unregister_stream", "ch": ch}))

        return Subscription(_cancel)

    def _terminate_inbound_stream(self, stream_id: int, err_code: str, err_msg: str) -> None:
        with self._lock:
            self._inbound_streams.pop(stream_id, None)
            ws = self._ws
        if ws is not None:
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

    def _http_json(
        self,
        method: str,
        path: str,
        body: Optional[Dict[str, Any]] = None,
        http_timeout: float = 10.0,
    ) -> Dict[str, Any]:
        url = f"{self.base_url}{path}"
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers = {"Content-Type": "application/json"} if data is not None else {}
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=http_timeout) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as e:
            raw = e.read().decode("utf-8", errors="replace")
            try:
                return json.loads(raw)
            except json.JSONDecodeError:
                raise ConnektError("INTERNAL_ERROR", f"HTTP {e.code}: {raw}") from e

    def _emit_peers(self, snapshot: List[PeerInfo]) -> None:
        with self._lock:
            listeners = list(self._peers_listeners)
        for fn in listeners:
            fn(list(snapshot))

    def _handle_event(self, msg: Dict[str, Any]) -> None:
        event = msg.get("event")
        if event == "peer_online":
            peer = PeerInfo.from_dict(msg["peer"])
            with self._lock:
                self._peers = [p for p in self._peers if p.peer_id != peer.peer_id] + [peer]
                snapshot = list(self._peers)
            self._emit_peers(snapshot)
        elif event == "peer_updated":
            peer = PeerInfo.from_dict(msg["peer"])
            with self._lock:
                self._peers = [peer if p.peer_id == peer.peer_id else p for p in self._peers]
                snapshot = list(self._peers)
            self._emit_peers(snapshot)
        elif event == "peer_offline":
            peer_id = str(msg.get("peer_id", ""))
            with self._lock:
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
                listeners = list(self._any_msg_listeners) + list(
                    self._msg_listeners.get(incoming.channel, [])
                )
            for fn in listeners:
                fn(incoming)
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
                self._inbound_streams[sid] = stream
                handler = self._stream_handlers.get(ch)
            if handler is None:
                stream.reject(f"no stream handler registered for channel '{ch}'")
                return

            def _run_stream() -> None:
                try:
                    handler(stream)
                except Exception:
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
        except Exception as exc:
            code = exc.code if isinstance(exc, ConnektError) else "HANDLER_ERROR"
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
