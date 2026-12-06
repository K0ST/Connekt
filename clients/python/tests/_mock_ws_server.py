"""Pure-stdlib RFC 6455 mock Control WebSocket server for deterministic Python unit tests."""

import base64
import hashlib
import json
import socket
import struct
import threading
from typing import Any, Callable, Dict, List, Optional, Tuple

_WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def _recv_exact(sock: socket.socket, n: int) -> Optional[bytes]:
    buf = bytearray()
    while len(buf) < n:
        try:
            chunk = sock.recv(n - len(buf))
        except OSError:
            return None
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)


def _read_http_headers(sock: socket.socket) -> Optional[bytes]:
    buf = bytearray()
    while len(buf) < 16384:
        try:
            chunk = sock.recv(1)
        except OSError:
            return None
        if not chunk:
            return None
        buf.extend(chunk)
        if buf.endswith(b"\r\n\r\n"):
            return bytes(buf)
    return None


def _build_server_frame(opcode: int, payload: bytes) -> bytes:
    head = bytearray([0x80 | (opcode & 0x0F)])
    length = len(payload)
    if length < 126:
        head.append(length)
    elif length <= 0xFFFF:
        head.append(126)
        head.extend(struct.pack("!H", length))
    else:
        head.append(127)
        head.extend(struct.pack("!Q", length))
    return bytes(head) + payload


class MockWsConnection:
    """Server-side RFC 6455 connection handle exposed to test callbacks."""

    def __init__(
        self,
        sock: socket.socket,
        request_path: str = "",
        headers: Optional[Dict[str, str]] = None,
    ) -> None:
        self._sock = sock
        self.request_path = request_path
        self.headers: Dict[str, str] = dict(headers or {})
        self._write_lock = threading.Lock()
        self.received_json: List[Dict[str, Any]] = []
        self.received_event = threading.Event()
        self.closed_event = threading.Event()

    def send_text(self, text: str) -> None:
        with self._write_lock:
            self._sock.sendall(_build_server_frame(0x1, text.encode("utf-8")))

    def send_json(self, obj: Dict[str, Any]) -> None:
        self.send_text(json.dumps(obj))

    def send_binary(self, data: bytes) -> None:
        with self._write_lock:
            self._sock.sendall(_build_server_frame(0x2, data))

    def send_stream_chunk(self, stream_id: int, payload: bytes) -> None:
        self.send_binary(struct.pack(">I", stream_id) + payload)

    def close_clean(self, code: int = 1000) -> None:
        with self._write_lock:
            try:
                self._sock.sendall(_build_server_frame(0x8, struct.pack("!H", code)))
            except OSError:
                pass
            try:
                self._sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                self._sock.close()
            except OSError:
                pass
        self.closed_event.set()

    def abort_raw(self) -> None:
        with self._write_lock:
            try:
                self._sock.close()
            except OSError:
                pass
        self.closed_event.set()

    def read_client_loop(self) -> None:
        try:
            while True:
                hdr = _recv_exact(self._sock, 2)
                if hdr is None:
                    break
                b0, b1 = hdr[0], hdr[1]
                opcode = b0 & 0x0F
                masked = (b1 & 0x80) != 0
                length = b1 & 0x7F
                if length == 126:
                    ext = _recv_exact(self._sock, 2)
                    if ext is None:
                        break
                    length = struct.unpack("!H", ext)[0]
                elif length == 127:
                    ext = _recv_exact(self._sock, 8)
                    if ext is None:
                        break
                    length = struct.unpack("!Q", ext)[0]
                mask = _recv_exact(self._sock, 4) if masked else None
                payload = _recv_exact(self._sock, length) if length > 0 else b""
                if payload is None:
                    break
                if mask is not None:
                    payload = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
                if opcode == 0x8:
                    self.close_clean()
                    break
                if opcode == 0x1:
                    try:
                        self.received_json.append(json.loads(payload.decode("utf-8")))
                        self.received_event.set()
                    except json.JSONDecodeError:
                        pass
        finally:
            self.closed_event.set()


class MockControlWsServer:
    """Minimal threaded TCP/WebSocket + optional HTTP server listening on 127.0.0.1:0."""

    def __init__(
        self,
        handler: Callable[[MockWsConnection], None],
        http_handler: Optional[Callable[[str, str, Dict[str, str], bytes], Tuple[int, str, bytes]]] = None,
    ) -> None:
        self._handler = handler
        self._http_handler = http_handler
        self._server_sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._server_sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._server_sock.bind(("127.0.0.1", 0))
        self._server_sock.listen(16)
        self.port = self._server_sock.getsockname()[1]
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._stop = False
        self._conns: List[MockWsConnection] = []
        self._lock = threading.Lock()
        self._accept_thread = threading.Thread(target=self._accept_loop, daemon=True)
        self._accept_thread.start()

    def _accept_loop(self) -> None:
        while not self._stop:
            try:
                client_sock, _ = self._server_sock.accept()
            except OSError:
                break
            threading.Thread(
                target=self._serve_client,
                args=(client_sock,),
                daemon=True,
            ).start()

    def _serve_client(self, sock: socket.socket) -> None:
        raw_headers = _read_http_headers(sock)
        if raw_headers is None:
            sock.close()
            return
        lines = raw_headers.decode("iso-8859-1").split("\r\n")
        req_parts = lines[0].split(" ") if lines else []
        method = req_parts[0] if len(req_parts) >= 1 else "GET"
        req_path = req_parts[1] if len(req_parts) >= 2 else "/"
        hdrs: Dict[str, str] = {}
        for line in lines[1:]:
            if ":" in line:
                name, val = line.split(":", 1)
                hdrs[name.strip().lower()] = val.strip()
        ws_key = hdrs.get("sec-websocket-key")
        if not ws_key:
            content_len = int(hdrs.get("content-length", "0") or "0")
            body = _recv_exact(sock, content_len) if content_len > 0 else b""
            if body is None:
                sock.close()
                return
            if self._http_handler is not None:
                status, content_type, resp_body = self._http_handler(method, req_path, hdrs, body)
            else:
                status, content_type, resp_body = (404, "text/plain", b"not found")
            resp_hdr = (
                f"HTTP/1.1 {status} OK\r\n"
                f"Content-Type: {content_type}\r\n"
                f"Content-Length: {len(resp_body)}\r\n"
                "Connection: close\r\n\r\n"
            ).encode("ascii")
            try:
                sock.sendall(resp_hdr + resp_body)
            except OSError:
                pass
            sock.close()
            return
        accept = base64.b64encode(
            hashlib.sha1((ws_key + _WS_GUID).encode("ascii")).digest()
        ).decode("ascii")
        resp = (
            "HTTP/1.1 101 Switching Protocols\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        try:
            sock.sendall(resp.encode("ascii"))
        except OSError:
            sock.close()
            return

        conn = MockWsConnection(sock, request_path=req_path, headers=hdrs)
        with self._lock:
            self._conns.append(conn)
        self._handler(conn)

    def close(self) -> None:
        self._stop = True
        try:
            self._server_sock.close()
        except OSError:
            pass
        with self._lock:
            conns = list(self._conns)
        for c in conns:
            c.abort_raw()

    def __enter__(self) -> "MockControlWsServer":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()
