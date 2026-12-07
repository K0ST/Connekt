"""Minimal stdlib-only RFC 6455 WebSocket client supporting text and binary frames."""

import base64
import hashlib
import os
import socket
import ssl
import struct
import threading
import time
from typing import Callable, Dict, Optional, Tuple
from urllib.parse import urlparse

_WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
# Match the Hub's Control WebSocket limit, including all continuation frames.
MAX_MESSAGE_BYTES = 32 * 1024 * 1024

OPCODE_CONT = 0x0
OPCODE_TEXT = 0x1
OPCODE_BINARY = 0x2
OPCODE_CLOSE = 0x8
OPCODE_PING = 0x9
OPCODE_PONG = 0xA


# One translation table per possible mask byte (64 KiB total). Translating
# the four interleaved slices avoids a Python loop for every payload byte.
_XOR_TABLES = tuple(bytes(value ^ key for value in range(256)) for key in range(256))


def _mask_payload(payload: bytes, mask: bytes) -> bytes:
    data = bytearray(payload)
    for index, key in enumerate(mask):
        data[index::4] = data[index::4].translate(_XOR_TABLES[key])
    return bytes(data)


class WebSocketUpgradeError(ConnectionError):
    def __init__(self, status_line: str) -> None:
        super().__init__(f"WebSocket upgrade failed: {status_line}")
        parts = status_line.split()
        self.status = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else None


class SimpleWebSocket:
    """Thread-safe RFC 6455 WebSocket client built strictly on the Python standard library."""

    def __init__(self, sock: socket.socket) -> None:
        self._sock = sock
        self._write_lock = threading.Lock()
        self._closed = False

    @classmethod
    def connect(
        cls,
        url: str,
        timeout: float = 5.0,
        headers: Optional[Dict[str, str]] = None,
        on_socket: Optional[Callable[[socket.socket], None]] = None,
    ) -> "SimpleWebSocket":
        parsed = urlparse(url)
        if parsed.scheme not in ("ws", "wss"):
            raise ValueError(f"Unsupported WebSocket scheme: {parsed.scheme}")
        is_tls = parsed.scheme == "wss"
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or (443 if is_tls else 80)
        path = parsed.path or "/"
        if parsed.query:
            path = f"{path}?{parsed.query}"
        host_header = f"[{host}]" if ":" in host else host
        if port != (443 if is_tls else 80):
            host_header = f"{host_header}:{port}"

        deadline = time.monotonic() + timeout
        sock = socket.create_connection((host, port), timeout=timeout)
        try:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            if is_tls:
                sock = ssl.create_default_context().wrap_socket(
                    sock, server_hostname=host, do_handshake_on_connect=False
                )
            if on_socket is not None:
                on_socket(sock)
            if isinstance(sock, ssl.SSLSocket):
                sock.settimeout(_remaining(deadline))
                sock.do_handshake()
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            extra_lines = ""
            if headers:
                for h_name, h_val in headers.items():
                    if "\r" in h_name or "\n" in h_name or "\r" in h_val or "\n" in h_val:
                        raise ValueError(f"Invalid CRLF in WebSocket header {h_name!r}")
                    extra_lines += f"{h_name}: {h_val}\r\n"
            req = (
                f"GET {path} HTTP/1.1\r\n"
                f"Host: {host_header}\r\n"
                f"Upgrade: websocket\r\n"
                f"Connection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\n"
                f"Sec-WebSocket-Version: 13\r\n"
                f"{extra_lines}\r\n"
            )
            sock.settimeout(_remaining(deadline))
            sock.sendall(req.encode("ascii"))

            header_bytes = _read_http_headers(sock, deadline)
            lines = header_bytes.decode("iso-8859-1").split("\r\n")
            if not lines or not lines[0].startswith("HTTP/1.1 101"):
                raise WebSocketUpgradeError(lines[0] if lines else "EOF")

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

            # Reject oversized messages before reading the mask or allocating the payload.
            if opcode in (OPCODE_CLOSE, OPCODE_PING, OPCODE_PONG):
                if not fin or length > 125:
                    self.close()
                    raise ConnectionError("Invalid WebSocket control frame")
            else:
                if opcode not in (OPCODE_TEXT, OPCODE_BINARY, OPCODE_CONT) or (
                    (opcode == OPCODE_CONT) != (fragments is not None)
                ):
                    self.close()
                    raise ConnectionError("Invalid WebSocket fragment sequence")
                buffered = len(fragments) if fragments is not None else 0
                if length > MAX_MESSAGE_BYTES - buffered:
                    self.close()
                    raise ConnectionError("WebSocket message exceeds size limit")

            mask_key = _recv_exact(self._sock, 4) if masked else None
            payload = _recv_exact(self._sock, length) if length > 0 else b""
            if payload is None:
                return None
            if mask_key is not None:
                payload = _mask_payload(payload, mask_key)

            if opcode == OPCODE_CLOSE:
                self.close()
                return None
            if opcode == OPCODE_PING:
                self._send_frame(OPCODE_PONG, payload)
                continue
            if opcode == OPCODE_PONG:
                continue
            if opcode in (OPCODE_TEXT, OPCODE_BINARY):
                if fin:
                    return (opcode, payload)
                frag_opcode = opcode
                fragments = bytearray(payload)
            elif opcode == OPCODE_CONT:
                assert fragments is not None
                fragments.extend(payload)
                if fin:
                    return (frag_opcode, bytes(fragments))
        return None

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        # A blocked sendall holds the lock and may never finish until shutdown.
        # Only attempt a graceful close frame if we can send it immediately.
        if self._write_lock.acquire(blocking=False):
            try:
                self._sock.settimeout(0.2)
                self._send_frame_locked(OPCODE_CLOSE, b"")
            except OSError:
                pass
            finally:
                self._write_lock.release()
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
            if self._closed:
                raise ConnectionError("WebSocket is closed")
            self._send_frame_locked(opcode, payload)

    def _send_frame_locked(self, opcode: int, payload: bytes) -> None:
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
        masked = _mask_payload(payload, mask)
        self._sock.sendall(bytes(head) + masked)


def _remaining(deadline: float) -> float:
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("Timed out during WebSocket upgrade")
    return remaining


def _read_http_headers(sock: socket.socket, deadline: float) -> bytes:
    buf = bytearray()
    while len(buf) < 16384:
        # An occasional byte must not extend the handshake indefinitely.
        sock.settimeout(_remaining(deadline))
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
        if len(chunk) == n:
            return chunk
        buf.extend(chunk)
    return bytes(buf)
