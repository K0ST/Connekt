"""Category: Connection lifecycle, listener isolation & cancel-safe close tests (C4, C2, C3)."""

import json
import logging
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

from connekt_hub._control import ControlConnection
from connekt_hub import ConnektError
from connekt_hub._process import spawn_daemon
from connekt_hub._ws import SimpleWebSocket, WebSocketUpgradeError

from _mock_daemon import make_mock_daemon
from _mock_ws_server import MockControlWsServer, MockWsConnection


def _pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


class ConnectionLifecycleTest(unittest.TestCase):
    def test_file_registration_ownership_and_native_confirmation_loss(self):
        binary = Path(__file__).resolve().parents[3] / "server/target/debug/connekt-hub"
        if not binary.is_file():
            self.skipTest("build the local Hub binary for registration verification")
        with spawn_daemon(str(binary), listen="127.0.0.1:0", transports=["lan"],
                          enable_bonjour=False, enable_udp_discovery=False) as hub:
            second = ControlConnection(base_url=hub.ready["http_url"], token=hub.ready.get("auth_token"))
            try:
                second.connect()
                owner = hub.client.channel("file_send")
                candidate = second.channel("file_send")
                owner.on_file(lambda f: f.reject())
                owner.wait_for_registration("file", 1000)
                candidate.on_file(lambda f: f.reject())
                with self.assertRaises(ConnektError) as failure:
                    candidate.wait_for_registration("file", 1000)
                self.assertEqual(failure.exception.code, "NO_HANDLER")
                self.assertTrue(second._can_use_native_file_send())
            finally:
                second.close()

        entered = threading.Event()
        control = ControlConnection()
        control._ws = mock.Mock()
        control._ws.send_text.side_effect = lambda _raw: entered.set()
        errors = []
        def send():
            try:
                control.send_file_native("peer", "f", "source", id="a", name="source")
            except ConnektError as error:
                errors.append(error.code)
        sender = threading.Thread(target=send)
        sender.start()
        self.assertTrue(entered.wait(1))
        control.close()
        sender.join(1)
        self.assertEqual(errors, ["CONFIRMATION_UNKNOWN"])

    def test_managed_hub_releases_explicit_pairing_directory_after_hard_host_exit(self):
        binary = Path(__file__).resolve().parents[3] / "server/target/debug/connekt-hub"
        if not binary.is_file():
            self.skipTest("build the local Hub binary for this process test")
        with tempfile.TemporaryDirectory() as directory:
            script = (
                "import os, sys; from connekt_hub._process import spawn_daemon; "
                "hub=spawn_daemon(sys.argv[1], listen='127.0.0.1:0', transports=['lan'], "
                "pairing_mode='required', pairing_dir=sys.argv[2], enable_bonjour=False, enable_udp_discovery=False); "
                "print(hub.process.pid, flush=True); os._exit(17)"
            )
            host = subprocess.run([sys.executable, "-c", script, str(binary), directory],
                                  capture_output=True, text=True, timeout=10)
            self.assertEqual(host.returncode, 17, host.stderr)
            pid = int(host.stdout.strip())
            deadline = time.monotonic() + 4
            try:
                while _pid_alive(pid) and time.monotonic() < deadline:
                    time.sleep(0.025)
                self.assertFalse(_pid_alive(pid))
                with spawn_daemon(str(binary), listen="127.0.0.1:0", transports=["lan"],
                                  pairing_mode="required", pairing_dir=directory,
                                  enable_bonjour=False, enable_udp_discovery=False) as replacement:
                    self.assertIsNone(replacement.process.poll())
            finally:
                if _pid_alive(pid):
                    os.kill(pid, 15)

    def test_close_cancels_cooperating_request_while_message_listener_is_blocked(self):
        client = ControlConnection()
        client._ws = mock.Mock()
        entered, release, request_done = threading.Event(), threading.Event(), threading.Event()
        other_message = threading.Event()
        client.channel("other").on_message(lambda _msg: other_message.set())
        requests = []
        handling = threading.Event()

        def slow_message(_msg):
            entered.set()
            release.wait(2)
        def request(req):
            requests.append(req)
            handling.set()
            req.cancelled.wait(2)
            request_done.set()
            return "done"

        client.channel("m").on_message(slow_message)
        client.channel("r").on_request(request)
        try:
            client._handle_event({"event": "message", "ch": "m"})
            self.assertTrue(entered.wait(1))
            client._handle_event({"event": "message", "ch": "other"})
            self.assertTrue(other_message.wait(1))
            for _ in range(1025):
                client._handle_event({"event": "message", "ch": "m"})
            self.assertEqual(client.message_handler_rejections, 1)
            client._handle_event({"event": "request", "ch": "r", "req_id": 1})
            self.assertTrue(handling.wait(1))
            client.close()
            self.assertTrue(request_done.wait(1))
            self.assertTrue(requests[0].cancelled.is_set())
        finally:
            release.set()
            client.close()

    def test_refresh_does_not_replace_live_peer_changes_or_expose_the_cache(self) -> None:
        client = ControlConnection()

        def delayed_response(*args):
            client._handle_event({"event": "peer_online", "peer": {"peer_id": "recent"}})
            return {"peers": [{"peer_id": "stale"}]}

        with mock.patch.object(client, "_http_json", side_effect=delayed_response):
            snapshot = client.refresh_peers()
        self.assertEqual([p.peer_id for p in snapshot], ["recent"])
        snapshot.clear()
        self.assertEqual([p.peer_id for p in client.peers], ["recent"])

    def test_close_interrupts_a_stalled_http_upgrade(self) -> None:
        with socket.create_server(("127.0.0.1", 0)) as server:
            server.settimeout(2)
            client = ControlConnection(f"http://127.0.0.1:{server.getsockname()[1]}")
            errors = []

            def connect():
                try:
                    client.connect(timeout=5)
                except ConnektError as exc:
                    errors.append(exc.code)

            thread = threading.Thread(target=connect, daemon=True)
            thread.start()
            with server.accept()[0] as sock:
                sock.settimeout(2)
                self.assertTrue(sock.recv(1024))
                client.close()
                thread.join(1)
                self.assertFalse(thread.is_alive(), "close left the HTTP response read blocked")
                self.assertEqual(errors, ["CLOSED"])
                self.assertEqual(client._pending_connect_cancels, {})

    def test_rejected_channel_registration_is_visible(self) -> None:
        client = ControlConnection()
        with self.assertLogs("connekt_hub", level="WARNING") as logs:
            client._handle_event({
                "event": "error", "err_code": "INVALID_REQUEST",
                "err_msg": "Stream channel already registered: files",
            })
        self.assertIn("INVALID_REQUEST: Stream channel already registered: files", logs.output[0])

    def test_request_subscriptions_preserve_filters_and_skip_data_only_channels(self) -> None:
        sent = []
        original = SimpleWebSocket.send_text

        def send(ws, data):
            sent.append(json.loads(data))
            original(ws, data)

        def handle(conn):
            conn.send_json({"event": "peer_list", "peers": []})
            conn.read_client_loop()

        with MockControlWsServer(handle) as srv, mock.patch.object(SimpleWebSocket, "send_text", send):
            client = ControlConnection(base_url=srv.base_url)
            client.channel("logs").on_message(lambda m: None)
            with client:
                self.assertEqual(sent[-1]["request_channels"], [])
                client.subscribe_filter(["chat", "logs"], ["phone"])
                old = client.channel("chat").on_request(lambda req: "old")
                current = client.channel("chat").on_request(lambda req: "new")
                old.cancel()
                self.assertEqual(sent[-1]["request_channels"], ["chat"])
                client.connect()
                self.assertEqual(sent[-1]["request_channels"], ["chat"])
                current.cancel()
                self.assertEqual(sent[-1], {
                    "action": "subscribe", "channels": ["chat", "logs"],
                    "peers": ["phone"], "request_channels": [],
                })

    def test_connect_errors_and_invalid_request_target(self) -> None:
        client = ControlConnection(token="do-not-echo-this-token")
        for failure, expected in [
            (WebSocketUpgradeError("HTTP/1.1 401 Unauthorized"), "UNAUTHORIZED"),
            (WebSocketUpgradeError("HTTP/1.1 403 Forbidden"), "FORBIDDEN"),
            (ConnectionRefusedError(), "PEER_OFFLINE"),
            (TimeoutError(), "TIMEOUT"),
        ]:
            with mock.patch.object(SimpleWebSocket, "connect", side_effect=failure):
                with self.assertRaises(ConnektError) as ctx:
                    client.connect()
            self.assertEqual(ctx.exception.code, expected)
            self.assertNotIn("do-not-echo-this-token", str(ctx.exception))
        channel = client.channel("echo")
        for name in ("send", "request", "post", "post_to"):
            self.assertFalse(hasattr(channel, name))
        for target in ["", "   ", "*", " * ", ["one"], ["one", "two"], None]:
            with self.assertRaises(ConnektError) as ctx:
                channel.request_to(target)
            self.assertEqual(ctx.exception.code, "INVALID_REQUEST")

    def test_register_and_cancel_while_sending_initial_stream_subscriptions(self) -> None:
        paused = threading.Event()
        resume = threading.Event()
        actions = []
        errors = []
        original = SimpleWebSocket.send_text

        def send(ws, data):
            original(ws, data)
            msg = json.loads(data)
            if msg["action"] == "subscribe":
                self.assertEqual(msg["request_channels"], [])
                return
            actions.append((msg["action"], msg["ch"]))
            if len(actions) == 1:
                paused.set()
                self.assertTrue(resume.wait(2))

        def handle(conn):
            conn.send_json({"event": "peer_list", "peers": []})
            conn.read_client_loop()

        with MockControlWsServer(handle) as srv, mock.patch.object(SimpleWebSocket, "send_text", send):
            client = ControlConnection(base_url=srv.base_url)
            old = client.channel("old").on_stream(lambda stream: None)

            def connect():
                try:
                    client.connect(timeout=3)
                except Exception as exc:
                    errors.append(exc)

            thread = threading.Thread(target=connect, daemon=True)
            thread.start()
            try:
                self.assertTrue(paused.wait(1))
                client.channel("new").on_stream(lambda stream: None)
                old.cancel()
                resume.set()
                thread.join(timeout=2)
                self.assertFalse(thread.is_alive())
                self.assertEqual(errors, [])
                self.assertEqual(actions, [
                    ("register_stream", "old"),
                    ("unregister_stream", "old"),
                    ("register_stream", "new"),
                ])
            finally:
                resume.set()
                client.close()

    def test_wrong_hub_cannot_receive_subscriptions_or_an_upload_during_connect(self) -> None:
        reading = threading.Event()
        proceed = threading.Event()
        connections = []
        errors = []
        handled = []
        original = SimpleWebSocket.recv

        def paused(ws):
            reading.set()
            self.assertTrue(proceed.wait(3))
            return original(ws)

        def handle(conn):
            connections.append(conn)
            for event in ("message", "request", "stream_open"):
                conn.send_json({"event": event, "ch": "jobs", "src": "impostor", "req_id": 1, "stream_id": 2})
            conn.send_json({"event": "peer_list", "app_id": "other", "peers": [{"peer_id": "fake"}]})
            conn.read_client_loop()

        with MockControlWsServer(handle) as srv, mock.patch.object(SimpleWebSocket, "recv", paused):
            client = ControlConnection(srv.base_url, app_id="expected")
            channel = client.channel("jobs")
            channel.on_message(handled.append)
            channel.on_request(handled.append)
            channel.on_stream(handled.append)

            def connect():
                try:
                    client.connect(timeout=4)
                except ConnektError as exc:
                    errors.append(exc.code)

            thread = threading.Thread(target=connect, daemon=True)
            thread.start()
            try:
                self.assertTrue(reading.wait(2))
                with self.assertRaises(ConnektError) as err:
                    channel.open_stream("phone", {"filename": "private.bin"})
                self.assertEqual(err.exception.code, "PEER_OFFLINE")
                proceed.set()
                thread.join(3)
                self.assertFalse(thread.is_alive())
                self.assertEqual(errors, ["APP_ID_MISMATCH"])
                self.assertTrue(connections[0].closed_event.wait(2))
                self.assertEqual(connections[0].received_json, [])
                self.assertEqual(handled, [])
                self.assertEqual(client.peers, [])
            finally:
                proceed.set()
                client.close()
                thread.join(2)

    def test_invalid_hub_snapshot_cannot_complete_connect(self) -> None:
        for snapshot in ({}, {"peers": {}}, {"peers": [{"peer_id": ""}]}):
            def handle(conn):
                conn.send_json({"event": "peer_list", **snapshot})
                conn.read_client_loop()

            with self.subTest(snapshot=snapshot), MockControlWsServer(handle) as srv:
                client = ControlConnection(srv.base_url)
                try:
                    with self.assertRaises(ConnektError) as err:
                        client.connect(timeout=2)
                    self.assertEqual(err.exception.code, "INTERNAL_ERROR")
                    self.assertEqual(client.peers, [])
                finally:
                    client.close()

    def test_later_peer_list_replaces_the_previous_snapshot(self) -> None:
        recovered = threading.Event()

        def handle(conn):
            conn.send_json({"event": "peer_list", "peers": [{"peer_id": "old"}]})
            conn.send_json({"event": "peer_list", "peers": [{"peer_id": "current"}]})
            conn.read_client_loop()

        with MockControlWsServer(handle) as srv:
            client = ControlConnection(base_url=srv.base_url)
            client.on_peers_changed(lambda peers: recovered.set() if peers[0].peer_id == "current" else None)
            try:
                client.connect(timeout=2)
                self.assertTrue(recovered.wait(1))
                self.assertEqual([p.peer_id for p in client.peers], ["current"])
            finally:
                client.close()

    def test_unexpected_control_close_clears_cached_peers_and_notifies_hub(self) -> None:
        drop = threading.Event()
        offline = threading.Event()

        def handle(conn):
            conn.send_json({"event": "peer_list", "peers": [{"peer_id": "old", "transports": ["lan"]}]})
            drop.wait(2)
            conn.close_clean(1000)

        with MockControlWsServer(handle) as srv:
            client = ControlConnection(base_url=srv.base_url)
            client.on_peers_changed(lambda peers: offline.set() if not peers else None)
            try:
                client.connect(timeout=2)
                self.assertEqual([p.peer_id for p in client.peers], ["old"])
                drop.set()
                self.assertTrue(offline.wait(2))
                self.assertEqual(client.peers, [])
            finally:
                client.close()

    def test_connect_fails_when_ws_closes_cleanly_before_peer_list(self) -> None:
        def _handler(conn: MockWsConnection) -> None:
            time.sleep(0.01)
            conn.close_clean(1000)

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                with self.assertRaises(ConnektError) as ctx:
                    client.connect(timeout=2.0)
                self.assertEqual(ctx.exception.code, "INTERNAL_ERROR")
                self.assertIn("before initial peer_list", ctx.exception.message)
                self.assertIsNone(client._ws)
                self.assertIsNone(client._reader_thread)
            finally:
                client.close()

    def test_connect_fails_when_server_sends_invalid_json_before_peer_list(self) -> None:
        def _handler(conn: MockWsConnection) -> None:
            conn.send_text("{corrupt-json")
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                with self.assertRaises(ConnektError) as ctx:
                    client.connect(timeout=2.0)
                self.assertEqual(ctx.exception.code, "INTERNAL_ERROR")
                self.assertIn("before initial peer_list", ctx.exception.message)
                self.assertIsNone(client._ws)
            finally:
                client.close()

    def test_connect_times_out_and_cleans_up_when_peer_list_never_arrives(self) -> None:
        conns = []

        def _handler(conn: MockWsConnection) -> None:
            conns.append(conn)
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                t0 = time.monotonic()
                with self.assertRaises(ConnektError) as ctx:
                    client.connect(timeout=0.12)
                elapsed = time.monotonic() - t0
                self.assertEqual(ctx.exception.code, "TIMEOUT")
                self.assertLess(elapsed, 1.0)
                self.assertIsNone(client._ws)
                self.assertTrue(conns[0].closed_event.wait(timeout=1.0))
            finally:
                client.close()

    def test_connect_succeeds_on_empty_initial_peer_list(self) -> None:
        emitted = []
        emitted_ev = threading.Event()

        def _handler(conn: MockWsConnection) -> None:
            conn.send_json({"event": "peer_list", "peers": []})
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            client.on_peers_changed(lambda peers: (emitted.append(peers), emitted_ev.set()))
            try:
                client.connect(timeout=2.0)
                self.assertEqual(client.peers, [])
                self.assertIsNotNone(client._ws)
                self.assertTrue(emitted_ev.wait(timeout=1.0))
                self.assertEqual(emitted, [[]])
            finally:
                client.close()

    def test_connect_succeeds_on_non_empty_initial_peer_list(self) -> None:
        sample_peer = {
            "peer_id": "dev1/com.app",
            "device_id": "dev1",
            "serial": "SER1",
            "package_name": "com.app",
            "app_name": "Demo",
            "process_name": "com.app",
            "pid": 1234,
            "platform": "android",
            "model": "Pixel 9",
            "manufacturer": "Google",
            "os_version": "15",
            "sdk_version": "0.2.0",
            "transports": ["adb"],
            "active_transport": "adb",
            "connected_at_ms": 1000,
        }

        def _handler(conn: MockWsConnection) -> None:
            conn.send_json({"event": "peer_list", "peers": [sample_peer]})
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            try:
                client.connect(timeout=2.0)
                self.assertEqual(len(client.peers), 1)
                self.assertEqual(client.peers[0].peer_id, "dev1/com.app")
            finally:
                client.close()

    def _mock_daemon(self) -> Path:
        return make_mock_daemon(
            self,
            'echo $$ > "$0.pid"\n'
            'printf "%s\\n" "$@" > "$0.args"\n'
            'cat "$0.ready"\n'
            'exec sleep 30\n'
        )

    @staticmethod
    def _point_daemon_at(script: Path, srv: MockControlWsServer, **extra) -> None:
        script.with_suffix(".pid").unlink(missing_ok=True)
        script.with_suffix(".ready").write_text(json.dumps({
            "event": "ready", "version": "0.3.0", "addr": f"127.0.0.1:{srv.port}",
            "http_url": srv.base_url, "api_url": f"{srv.base_url}/api/v1",
            "control_ws_url": f"ws://127.0.0.1:{srv.port}/api/v1/control",
            "device_ws_url": f"ws://127.0.0.1:{srv.port}/ws",
            "adb_enabled": False, "lan_ws_enabled": True, **extra,
        }) + "\n")

    def test_spawn_daemon_fails_and_reaps_child_when_control_ws_closes_or_hangs(self) -> None:
        script = self._mock_daemon()

        def assert_reaped():
            child_pid = int(script.with_suffix(".pid").read_text().strip())
            self.assertFalse(_pid_alive(child_pid), "spawn_daemon must reap the child")

        script.with_suffix(".ready").write_text(json.dumps({"event": "ready"}) + "\n")
        with self.assertRaisesRegex(ConnektError, "http_url"):
            spawn_daemon(binary_path=str(script), startup_timeout=2.5)
        assert_reaped()

        def _close_early(conn: MockWsConnection) -> None:
            time.sleep(0.01)
            conn.close_clean(1000)

        with MockControlWsServer(_close_early) as srv:
            self._point_daemon_at(script, srv)
            with self.assertRaises(ConnektError) as ctx:
                spawn_daemon(binary_path=str(script), startup_timeout=2.5)
            self.assertEqual(ctx.exception.code, "INTERNAL_ERROR")
            self.assertIn("peer_list", ctx.exception.message)
            assert_reaped()

        connected = threading.Event()

        def _hang(conn: MockWsConnection) -> None:
            connected.set()
            conn.read_client_loop()

        with MockControlWsServer(_hang) as srv:
            self._point_daemon_at(script, srv)
            t0 = time.monotonic()
            with self.assertRaises(ConnektError) as ctx:
                spawn_daemon(binary_path=str(script), startup_timeout=1.0)
            elapsed = time.monotonic() - t0
            self.assertTrue(connected.is_set(), "must reach the WebSocket handshake before timeout")
            self.assertEqual(ctx.exception.code, "TIMEOUT")
            self.assertIn("peer_list", ctx.exception.message)
            self.assertLess(elapsed, 2.5, f"startup_timeout must govern connect() too (took {elapsed:.3f}s)")
            assert_reaped()

        def _empty_ok(conn: MockWsConnection) -> None:
            conn.send_json({"event": "peer_list", "peers": []})
            conn.read_client_loop()

        with MockControlWsServer(_empty_ok) as srv:
            self._point_daemon_at(script, srv)
            with spawn_daemon(binary_path=str(script), startup_timeout=2.5) as daemon:
                self.assertEqual(daemon.client.peers, [])
            assert_reaped()

    def test_token_propagates_to_http_bearer_ws_header_ws_query_and_spawn_daemon(self) -> None:
        secret = "py+secret/1"
        http_seen = []
        ws_seen = []

        def _http_handler(method: str, req_path: str, headers: dict, _body: bytes):
            auth = headers.get("authorization")
            http_seen.append((method, req_path, auth))
            if auth != f"Bearer {secret}":
                return (401, "text/plain", b"Unauthorized")
            if req_path == "/api/v1/health":
                return (200, "application/json", json.dumps({"status": "ok"}).encode("utf-8"))
            if req_path == "/api/v1/peers":
                return (200, "application/json", json.dumps({"peers": []}).encode("utf-8"))
            if req_path == "/api/v1/send":
                return (200, "application/json", json.dumps({"ok": True, "delivered_count": 1}).encode("utf-8"))
            if req_path == "/api/v1/request":
                return (
                    200,
                    "application/json",
                    json.dumps({"ok": True, "payload_encoding": "utf8", "payload": "pong-py"}).encode("utf-8"),
                )
            return (404, "text/plain", b"not found")

        def _ws_handler(conn: MockWsConnection) -> None:
            ws_seen.append((conn.request_path, conn.headers.get("authorization")))
            conn.send_json({"event": "peer_list", "peers": []})
            conn.read_client_loop()

        with MockControlWsServer(_ws_handler, http_handler=_http_handler) as srv:
            # 1. Direct ControlConnection HTTP + WS token propagation
            client = ControlConnection(base_url=srv.base_url, token=secret)
            try:
                self.assertEqual(client.health()["status"], "ok")
                self.assertEqual(client.refresh_peers(), [])
                self.assertEqual(client.channel("c").send_to("p1", "hi"), 1)
                self.assertEqual(client.channel("c").request_to("p1", "ping").text, "pong-py")
                client.connect(timeout=2.0)
                self.assertEqual(
                    ws_seen[0],
                    ("/api/v1/control?token=py%2Bsecret%2F1", f"Bearer {secret}"),
                )
                self.assertEqual(
                    http_seen,
                    [
                        ("GET", "/api/v1/health", f"Bearer {secret}"),
                        ("GET", "/api/v1/peers", f"Bearer {secret}"),
                        ("POST", "/api/v1/send", f"Bearer {secret}"),
                        ("POST", "/api/v1/request", f"Bearer {secret}"),
                    ],
                )
            finally:
                client.close()

            # 2. Unauthorized client raises ConnektError on both plain-text and JSON 401/403
            bad_client = ControlConnection(base_url=srv.base_url, token="wrong")
            with self.assertRaises(ConnektError) as ctx_401:
                bad_client.health()
            self.assertEqual(ctx_401.exception.code, "UNAUTHORIZED")
            self.assertIn("401", ctx_401.exception.message)

            # 2b. JSON 401/403 responses must raise ConnektError on health() and refresh_peers()
            #     without wiping cached peers!
            def _json_err_http(method: str, req_path: str, headers: dict, _body: bytes):
                if headers.get("authorization") == f"Bearer {secret}":
                    return (
                        200,
                        "application/json",
                        json.dumps(
                            {
                                "peers": [
                                    {
                                        "peer_id": "keep-me/app",
                                        "device_id": "d1",
                                        "package_name": "app",
                                        "app_name": "App",
                                        "process_name": "app",
                                        "pid": 1,
                                        "platform": "android",
                                        "model": "Pixel",
                                        "manufacturer": "Google",
                                        "os_version": "15",
                                        "sdk_version": "0.2.0",
                                        "transports": ["adb"],
                                        "active_transport": "adb",
                                        "connected_at_ms": 1,
                                    }
                                ]
                            }
                        ).encode("utf-8"),
                    )
                if req_path == "/api/v1/health":
                    return (
                        401,
                        "application/json",
                        json.dumps(
                            {"ok": False, "err_code": "UNAUTHORIZED", "err_msg": "invalid bearer token"}
                        ).encode("utf-8"),
                    )
                return (
                    403,
                    "application/json",
                    json.dumps({"error": "origin forbidden"}).encode("utf-8"),
                )

            with MockControlWsServer(lambda c: c.read_client_loop(), http_handler=_json_err_http) as err_srv:
                err_client = ControlConnection(base_url=err_srv.base_url, token=secret)
                self.assertEqual(len(err_client.refresh_peers()), 1)
                self.assertEqual(err_client.peers[0].peer_id, "keep-me/app")

                # Switch to invalid token -> health() & refresh_peers() must raise, not swallow JSON 401/403
                err_client._token = "bad-token"
                with self.assertRaises(ConnektError) as ctx_json_401:
                    err_client.health()
                self.assertEqual(ctx_json_401.exception.code, "UNAUTHORIZED")
                self.assertIn("invalid bearer token", ctx_json_401.exception.message)

                with self.assertRaises(ConnektError) as ctx_json_403:
                    err_client.refresh_peers()
                self.assertEqual(ctx_json_403.exception.code, "FORBIDDEN")
                self.assertIn("origin forbidden", ctx_json_403.exception.message)
                self.assertEqual(len(err_client.peers), 1, "failed refresh_peers must not wipe cached peers")

                # 2c. connect() failure (timeout) must never leak secret token in error message
                leak_client = ControlConnection(base_url=err_srv.base_url, token=secret)
                try:
                    with self.assertRaises(ConnektError) as ctx_to:
                        leak_client.connect(timeout=0.08)
                    self.assertEqual(ctx_to.exception.code, "TIMEOUT")
                    self.assertNotIn(secret, str(ctx_to.exception))
                    self.assertNotIn("py%2Bsecret%2F1", str(ctx_to.exception))
                finally:
                    leak_client.close()

            # 3. spawn_daemon passes --auth-token and also supports auto-generated ready.auth_token
            script = self._mock_daemon()
            self._point_daemon_at(script, srv, auth_token="auto-py-tok")
            with spawn_daemon(binary_path=str(script), startup_timeout=2.5, token=secret) as d1:
                self.assertEqual(d1.client.peers, [])
                cli_args = script.with_suffix(".args").read_text().splitlines()
                idx = cli_args.index("--auth-token")
                self.assertEqual(cli_args[idx + 1], secret)
                self.assertEqual(
                    ws_seen[-1],
                    ("/api/v1/control?token=py%2Bsecret%2F1", f"Bearer {secret}"),
                )

            with spawn_daemon(binary_path=str(script), startup_timeout=2.5) as d2:
                self.assertEqual(d2.client.peers, [])
                self.assertEqual(
                    ws_seen[-1],
                    ("/api/v1/control?token=auto-py-tok", "Bearer auto-py-tok"),
                )

    def test_c2_throwing_listeners_do_not_break_read_loop_or_skip_siblings(self) -> None:
        server_conns = []
        peers_second = []
        peers_ev = threading.Event()
        msg_second = []
        msg_ev = threading.Event()
        after_msg_ev = threading.Event()

        def _handler(conn: MockWsConnection) -> None:
            server_conns.append(conn)
            conn.send_json({"event": "peer_list", "peers": []})
            conn.read_client_loop()

        logger = logging.getLogger("connekt_hub")
        prev_level = logger.level
        logger.setLevel(logging.CRITICAL)
        try:
            with MockControlWsServer(_handler) as srv:
                client = ControlConnection(base_url=srv.base_url)

                def _bad_peers(_peers):
                    raise RuntimeError("boom-peers")

                def _ok_peers(peers):
                    peers_second.append(peers)
                    peers_ev.set()

                def _bad_msg(_m):
                    raise RuntimeError("boom-msg")

                def _ok_msg(m):
                    msg_second.append(m.text)
                    if m.text == "first":
                        msg_ev.set()
                    elif m.text == "second":
                        after_msg_ev.set()

                client.on_peers_changed(_bad_peers)
                client.on_peers_changed(_ok_peers)
                client.on_any_message(_bad_msg)
                client.channel("chat").on_message(_bad_msg)
                client.channel("chat").on_message(_ok_msg)
                try:
                    client.connect(timeout=2.0)
                    self.assertTrue(peers_ev.wait(timeout=1.0), "sibling on_peers_changed must run")
                    self.assertEqual(peers_second, [[]])
                    self.assertIsNotNone(client._ws, "throwing on_peers_changed must not tear down WS")

                    server_conns[0].send_json(
                        {
                            "event": "message",
                            "src": "dev/1",
                            "dst": "pc",
                            "ch": "chat",
                            "payload_encoding": "utf8",
                            "payload": "first",
                            "ts_ms": 1,
                        }
                    )
                    self.assertTrue(msg_ev.wait(timeout=1.0), "sibling on_message must run")

                    # Control loop must still be alive and deliver subsequent messages
                    server_conns[0].send_json(
                        {
                            "event": "message",
                            "src": "dev/1",
                            "dst": "pc",
                            "ch": "chat",
                            "payload_encoding": "utf8",
                            "payload": "second",
                            "ts_ms": 2,
                        }
                    )
                    self.assertTrue(after_msg_ev.wait(timeout=1.0), "_read_loop must remain alive")
                    self.assertEqual(msg_second, ["first", "second"])
                finally:
                    client.close()
        finally:
            logger.setLevel(prev_level)

    def test_c3_close_during_inflight_handshake_aborts_and_leaves_no_zombie_thread(self) -> None:
        handshake_entered = threading.Event()
        release_handshake = threading.Event()
        created_sockets = []
        orig_connect = SimpleWebSocket.connect

        def _paused_connect(url: str, timeout: float = 5.0, headers=None, **kwargs) -> SimpleWebSocket:
            ws = orig_connect(url, timeout=timeout, headers=headers, **kwargs)
            created_sockets.append(ws)
            handshake_entered.set()
            release_handshake.wait(timeout=3.0)
            return ws

        def _handler(conn: MockWsConnection) -> None:
            conn.send_json({"event": "peer_list", "peers": []})
            conn.read_client_loop()

        with MockControlWsServer(_handler) as srv:
            client = ControlConnection(base_url=srv.base_url)
            connect_result = []

            def _do_connect() -> None:
                try:
                    client.connect(timeout=3.0)
                    connect_result.append(("ok", None))
                except Exception as exc:
                    connect_result.append(("err", exc))

            with mock.patch.object(SimpleWebSocket, "connect", side_effect=_paused_connect):
                t = threading.Thread(target=_do_connect, daemon=True)
                t.start()
                self.assertTrue(handshake_entered.wait(timeout=1.0))

                # Close while SimpleWebSocket.connect() is still blocked in-flight
                client.close()
                release_handshake.set()
                t.join(timeout=2.0)

            self.assertEqual(len(connect_result), 1)
            kind, exc = connect_result[0]
            self.assertEqual(kind, "err", "connect() must not succeed after close() during handshake")
            self.assertIsInstance(exc, ConnektError)
            self.assertEqual(exc.code, "CLOSED")
            self.assertIsNone(client._ws, "no active ws may remain after close()")
            self.assertIsNone(client._reader_thread, "no zombie reader thread may be started")
            self.assertEqual(len(created_sockets), 1)
            self.assertTrue(created_sockets[0]._closed, "orphaned handshake socket must be closed")

    def test_c3_close_during_peer_list_wait_and_concurrent_connect_isolation(self) -> None:
        # 1. close() while blocked waiting for initial peer_list fails immediately with CLOSED
        def _silent(conn: MockWsConnection) -> None:
            conn.read_client_loop()

        with MockControlWsServer(_silent) as silent_srv:
            client = ControlConnection(base_url=silent_srv.base_url)
            res = []

            def _waiter() -> None:
                try:
                    client.connect(timeout=5.0)
                    res.append(("ok", None))
                except Exception as exc:
                    res.append(("err", exc))

            t = threading.Thread(target=_waiter, daemon=True)
            t.start()
            time.sleep(0.05)
            t0 = time.monotonic()
            client.close()
            t.join(timeout=2.0)
            elapsed = time.monotonic() - t0
            self.assertLess(elapsed, 1.0)
            self.assertEqual(res[0][0], "err")
            self.assertIsInstance(res[0][1], ConnektError)
            self.assertEqual(res[0][1].code, "CLOSED")
            self.assertIsNone(client._ws)
            self.assertIsNone(client._reader_thread)

        # 2. Concurrent connect() + rapid reconnect: stale slow attempt never clobbers newer connection
        call_count = 0
        call_lock = threading.Lock()
        first_entered = threading.Event()
        release_first = threading.Event()
        first_sockets = []
        orig_connect = SimpleWebSocket.connect

        def _raced_connect(url: str, timeout: float = 5.0, headers=None, **kwargs) -> SimpleWebSocket:
            nonlocal call_count
            with call_lock:
                call_count += 1
                idx = call_count
            if idx == 1:
                ws = orig_connect(url, timeout=timeout, headers=headers, **kwargs)
                first_sockets.append(ws)
                first_entered.set()
                release_first.wait(timeout=3.0)
                return ws
            return orig_connect(url, timeout=timeout, headers=headers, **kwargs)

        peer_v2 = {
            "peer_id": "new-conn/app",
            "device_id": "d2",
            "package_name": "app",
            "app_name": "NewConn",
            "process_name": "app",
            "pid": 2,
            "platform": "android",
            "model": "Pixel",
            "manufacturer": "Google",
            "os_version": "15",
            "sdk_version": "0.1.0",
            "transports": ["adb"],
            "active_transport": "adb",
            "connected_at_ms": 2,
        }

        def _ok_handler(conn: MockWsConnection) -> None:
            conn.send_json({"event": "peer_list", "peers": [peer_v2]})
            conn.read_client_loop()

        with MockControlWsServer(_ok_handler) as ok_srv:
            client = ControlConnection(base_url=ok_srv.base_url)
            first_res = []

            def _slow_first() -> None:
                try:
                    client.connect(timeout=3.0)
                    first_res.append(("ok", None))
                except Exception as exc:
                    first_res.append(("err", exc))

            try:
                with mock.patch.object(SimpleWebSocket, "connect", side_effect=_raced_connect):
                    t1 = threading.Thread(target=_slow_first, daemon=True)
                    t1.start()
                    self.assertTrue(first_entered.wait(timeout=1.0))

                    # Second connect supersedes the slow first attempt and succeeds
                    client.connect(timeout=2.0)
                    self.assertEqual([p.peer_id for p in client.peers], ["new-conn/app"])
                    active_ws = client._ws
                    self.assertIsNotNone(active_ws)

                    # Release slow first attempt; it must close its own socket and leave second intact
                    release_first.set()
                    t1.join(timeout=2.0)

                self.assertEqual(first_res[0][0], "err")
                self.assertIsInstance(first_res[0][1], ConnektError)
                self.assertEqual(first_res[0][1].code, "CLOSED")
                self.assertTrue(first_sockets[0]._closed, "superseded socket must be closed")
                self.assertIs(client._ws, active_ws, "superseded connect must not touch active ws")
                self.assertEqual([p.peer_id for p in client.peers], ["new-conn/app"])

                # Rapid close -> reconnect works cleanly
                client.close()
                client.connect(timeout=2.0)
                self.assertEqual([p.peer_id for p in client.peers], ["new-conn/app"])
            finally:
                client.close()


if __name__ == "__main__":
    unittest.main()
