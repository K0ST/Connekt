"""Framing limits and IPv6 upgrade requests for the standard-library client."""

import socket
import struct
import threading
import unittest
from unittest import mock

from connekt_hub._ws import MAX_MESSAGE_BYTES, OPCODE_BINARY, SimpleWebSocket, _mask_payload

from _mock_ws_server import MockControlWsServer


class WebSocketTest(unittest.TestCase):
    def test_slow_upgrade_bytes_do_not_extend_the_deadline(self) -> None:
        sock = mock.Mock()
        sock.recv.return_value = b"H"
        with mock.patch("connekt_hub._ws.socket.create_connection", return_value=sock), \
                mock.patch("connekt_hub._ws.time.monotonic", side_effect=[0, 0.1, 0.2, 0.8, 1.1]):
            with self.assertRaises(TimeoutError):
                SimpleWebSocket.connect("ws://localhost/ws", timeout=1)
        self.assertEqual(sock.recv.call_count, 2)
        sock.close.assert_called_once()

    def test_websocket_mask_matches_reference_for_partial_and_full_chunks(self) -> None:
        mask = bytes.fromhex("00ffabb2")
        for size in (0, 1, 2, 3, 4, 125, 126, 65535, 65536, 65537):
            data = (bytes(range(256)) * 257)[:size]
            expected = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
            self.assertEqual(_mask_payload(data, mask), expected)

    def test_close_interrupts_a_writer_waiting_for_socket_shutdown(self) -> None:
        sock = mock.Mock()
        started, shutdown = threading.Event(), threading.Event()
        sock.shutdown.side_effect = lambda how: shutdown.set()

        def send(data):
            started.set()
            shutdown.wait(2)

        sock.sendall.side_effect = send
        ws = SimpleWebSocket(sock)
        writer = threading.Thread(target=ws.send_binary, args=(b"test",))
        writer.start()
        self.assertTrue(started.wait(1))
        closer = threading.Thread(target=ws.close)
        closer.start()
        try:
            self.assertTrue(shutdown.wait(1), "close waited for a stalled writer")
        finally:
            shutdown.set()
            writer.join(1)
            closer.join(1)
        self.assertFalse(writer.is_alive())
        self.assertFalse(closer.is_alive())
        with self.assertRaises(ConnectionError):
            ws.send_binary(b"late")

    def test_rejects_large_length_before_reading_body(self) -> None:
        local, remote = socket.socketpair()
        with local, remote:
            local.settimeout(0.5)
            ws = SimpleWebSocket(local)
            remote.sendall(b"\x82\x7f" + struct.pack("!Q", MAX_MESSAGE_BYTES + 1))
            with self.assertRaisesRegex(ConnectionError, "size limit"):
                ws.recv()
            self.assertEqual(local.fileno(), -1)

    def test_rejects_fragmented_overflow_before_reading_last_fragment(self) -> None:
        local, remote = socket.socketpair()
        with local, remote, mock.patch("connekt_hub._ws.MAX_MESSAGE_BYTES", 4):
            local.settimeout(0.5)
            ws = SimpleWebSocket(local)
            remote.sendall(b"\x01\x03abc\x80\x02")
            with self.assertRaisesRegex(ConnectionError, "size limit"):
                ws.recv()
            self.assertEqual(local.fileno(), -1)

    def test_ping_between_fragments_does_not_consume_budget(self) -> None:
        local, remote = socket.socketpair()
        with local, remote, mock.patch("connekt_hub._ws.MAX_MESSAGE_BYTES", 4):
            local.settimeout(0.5)
            ws = SimpleWebSocket(local)
            remote.sendall(b"\x02\x03abc\x89\x02hi\x80\x01d")
            self.assertEqual(ws.recv(), (OPCODE_BINARY, b"abcd"))

    def test_ipv6_host_header_brackets_and_default_port(self) -> None:
        connect = socket.create_connection
        received = threading.Event()
        hosts = []

        def handle(conn):
            hosts.append(conn.headers["host"])
            received.set()
            conn.read_client_loop()

        with MockControlWsServer(handle) as srv:
            def redirect(addr, timeout):
                self.assertEqual(addr[0], "::1")
                return connect(("127.0.0.1", srv.port), timeout)

            with mock.patch("connekt_hub._ws.socket.create_connection", side_effect=redirect):
                for address in ("[::1]:9527", "[::1]"):
                    received.clear()
                    ws = SimpleWebSocket.connect(f"ws://{address}/api/v1/control")
                    try:
                        self.assertTrue(received.wait(1))
                        self.assertEqual(hosts[-1], address)
                    finally:
                        ws.close()
