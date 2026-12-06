"""Framing limits and IPv6 upgrade requests for the standard-library client."""

import socket
import struct
import threading
import unittest
from unittest import mock

from connekt._ws import MAX_MESSAGE_BYTES, OPCODE_BINARY, SimpleWebSocket

from _mock_ws_server import MockControlWsServer


class WebSocketTest(unittest.TestCase):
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
        with local, remote, mock.patch("connekt._ws.MAX_MESSAGE_BYTES", 4):
            local.settimeout(0.5)
            ws = SimpleWebSocket(local)
            remote.sendall(b"\x01\x03abc\x80\x02")
            with self.assertRaisesRegex(ConnectionError, "size limit"):
                ws.recv()
            self.assertEqual(local.fileno(), -1)

    def test_ping_between_fragments_does_not_consume_budget(self) -> None:
        local, remote = socket.socketpair()
        with local, remote, mock.patch("connekt._ws.MAX_MESSAGE_BYTES", 4):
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

            with mock.patch("connekt._ws.socket.create_connection", side_effect=redirect):
                for address in ("[::1]:9527", "[::1]"):
                    received.clear()
                    ws = SimpleWebSocket.connect(f"ws://{address}/api/v1/control")
                    try:
                        self.assertTrue(received.wait(1))
                        self.assertEqual(hosts[-1], address)
                    finally:
                        ws.close()
