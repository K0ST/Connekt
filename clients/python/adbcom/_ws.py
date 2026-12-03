"""Minimal stdlib-only RFC 6455 WebSocket client supporting text and binary frames."""

import base64
import hashlib
import os
import socket
import ssl
import struct
import threading
from typing import Optional, Tuple
from urllib.parse import urlparse

_WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

OPCODE_CONT = 0x0
OPCODE_TEXT = 0x1
OPCODE_BINARY = 0x2
OPCODE_CLOSE = 0x8
OPCODE_PING = 0x9
OPCODE_PONG = 0xA


class SimpleWebSocket:
    """Thread-safe RFC 6455 WebSocket client built strictly on the Python standard library."""

    def __init__(self, sock: socket.socket) -> None:
        self._sock = sock
        self._write_lock = threading.Lock()
        self._closed = False

    @classmethod
    def connect(cls, url: str, timeout: float = 5.0) -> "SimpleWebSocket":
        parsed = urlparse(url)
        if parsed.scheme not in ("ws", "wss"):
            raise ValueError(f"Unsupported WebSocket scheme: {parsed.scheme}")
        is_tls = parsed.scheme == "wss"
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or (443 if is_tls else 80)
        path = parsed.path or "/"
        if parsed.query:
            path = f"{path}?{parsed.query}"
        host_header = host if ((is_tls and port == 443) or (not is_tls and port == 80)) else f"{host}:{port}"

        raw_sock = socket.create_connection((host, port), timeout=timeout)
        raw_sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        if is_tls:
            ctx = ssl.create_default_context()
            sock: socket.socket = ctx.wrap_socket(raw_sock, server_hostname=host)
        else:
            sock = raw_sock

        try:
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            req = (
                f"GET {path} HTTP/1.1\r\n"
                f"Host: {host_header}\r\n"
                f"Upgrade: websocket\r\n"
                f"Connection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\n"
                f"Sec-WebSocket-Version: 13\r\n\r\n"
            )
            sock.sendall(req.encode("ascii"))

            header_bytes = _read_http_headers(sock)
            lines = header_bytes.decode("iso-8859-1").split("\r\n")
            if not lines or not lines[0].startswith("HTTP/1.1 101"):
                raise ConnectionError(f"WebSocket upgrade failed: {lines[0] if lines else 'EOF'}")

            accept = None
            for line in lines[1:]:
                if ":" in line:
                    name, val = line.split(":", 1)
                    if name.strip().lower() == "sec-websocket-accept":
                        accept = val.strip()
            expected = base64.b64encode(
                hashlib.sha1((key + _WS_GUID).encode("ascii")).digest()
            ).decode("ascii")
            if accept != expected:
                raise ConnectionError("Invalid Sec-WebSocket-Accept header")

            sock.settimeout(None)
            return cls(sock)
        except Exception:
            try:
                sock.close()
            except OSError:
                pass
            raise

    def send_text(self, text: str) -> None:
        self._send_frame(OPCODE_TEXT, text.encode("utf-8"))

    def send_binary(self, data: bytes) -> None:
        self._send_frame(OPCODE_BINARY, data)

    def recv(self) -> Optional[Tuple[int, bytes]]:
        """Reads the next complete text or binary message. Returns `None` on close/EOF."""
        fragments: Optional[bytearray] = None
        frag_opcode = 0
        while not self._closed:
            header = _recv_exact(self._sock, 2)
            if header is None:
                return None
            b0, b1 = header[0], header[1]
            fin = (b0 & 0x80) != 0
            opcode = b0 & 0x0F
            masked = (b1 & 0x80) != 0
            length = b1 & 0x7F
            if length == 126:
                ext = _recv_exact(self._sock, 2)
                if ext is None:
                    return None
                length = struct.unpack("!H", ext)[0]
            elif length == 127:
                ext = _recv_exact(self._sock, 8)
                if ext is None:
                    return None
                length = struct.unpack("!Q", ext)[0]

            mask_key = _recv_exact(self._sock, 4) if masked else None
            payload = _recv_exact(self._sock, length) if length > 0 else b""
            if payload is None:
                return None
            if mask_key is not None:
                payload = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))

            if opcode == OPCODE_CLOSE:
                self.close()
                return None
            if opcode == OPCODE_PING:
                self._send_frame(OPCODE_PONG, payload)
                continue
            if opcode == OPCODE_PONG:
                continue
            if opcode in (OPCODE_TEXT, OPCODE_BINARY):
                if fin and fragments is None:
                    return (opcode, payload)
                frag_opcode = opcode
                fragments = bytearray(payload)
                if fin:
                    return (frag_opcode, bytes(fragments))
            elif opcode == OPCODE_CONT:
                if fragments is None:
                    raise ConnectionError("Unexpected WebSocket continuation frame")
                fragments.extend(payload)
                if fin:
                    return (frag_opcode, bytes(fragments))
        return None

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        try:
            self._send_frame(OPCODE_CLOSE, b"")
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

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        with self._write_lock:
            length = len(payload)
            head = bytearray()
            head.append(0x80 | (opcode & 0x0F))
            if length < 126:
                head.append(0x80 | length)
            elif length <= 0xFFFF:
                head.append(0x80 | 126)
                head.extend(struct.pack("!H", length))
            else:
                head.append(0x80 | 127)
                head.extend(struct.pack("!Q", length))

            mask = os.urandom(4)
            head.extend(mask)
            masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
            self._sock.sendall(bytes(head) + masked)


def _read_http_headers(sock: socket.socket) -> bytes:
    buf = bytearray()
    while len(buf) < 16384:
        chunk = sock.recv(1)
        if not chunk:
            raise EOFError("EOF during WebSocket HTTP upgrade")
        buf.extend(chunk)
        if buf.endswith(b"\r\n\r\n"):
            return bytes(buf)
    raise ConnectionError("WebSocket upgrade headers exceeded 16KB")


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
