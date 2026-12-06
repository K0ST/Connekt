"""Integration tests verifying the zero-dependency Python SDK against the real connekt-hub binary."""

import json
import pathlib
import queue
import struct
import threading
import time
import unittest

from connekt import ConnektClient, ConnektError, Payload, Target, spawn_daemon
from connekt._ws import OPCODE_BINARY, SimpleWebSocket

DAEMON_BIN = str(
    pathlib.Path(__file__).resolve().parents[3] / "server" / "target" / "debug" / "connekt-hub"
)


def encode_frame(
    frame_type: int,
    header_obj: dict,
    payload: bytes = b"",
    req_id: int = 0,
    flags: int = 0,
    stream_id: int = 0,
) -> bytes:
    hdr = json.dumps(header_obj).encode("utf-8") if header_obj is not None else b""
    fixed = struct.pack(">2sBBBIIHI", b"CK", 1, frame_type, flags, req_id, stream_id, len(hdr), len(payload))
    return fixed + hdr + payload


def decode_frame(data: bytes):
    _, _, ftype, flags, req_id, stream_id, hdr_len, payload_len = struct.unpack(">2sBBBIIHI", data[:19])
    hdr = json.loads(data[19 : 19 + hdr_len].decode("utf-8")) if hdr_len else {}
    payload = data[19 + hdr_len : 19 + hdr_len + payload_len]
    return ftype, flags, req_id, stream_id, hdr, payload


class PythonClientIntegrationTest(unittest.TestCase):
    def test_named_hubs_reject_wrong_or_unscoped_clients(self) -> None:
        options = dict(binary_path=DAEMON_BIN, no_adb=True, no_usbmux=True,
                       no_udp_discovery=True, no_bonjour=True)
        with spawn_daemon(app_id=" alpha + one ", **options) as a, spawn_daemon(**options) as b:
            self.assertEqual(a.ready["app_id"], "alpha + one")
            self.assertEqual(a.client.health()["app_id"], "alpha + one")
            self.assertEqual(a.client.refresh_peers(), [])
            self.assertEqual(b.client.refresh_peers(), [])
            for daemon, wrong in ((a, None), (a, "beta"), (b, "alpha + one")):
                client = ConnektClient(daemon.ready["http_url"], app_id=wrong)
                try:
                    for call in (client.connect, client.refresh_peers,
                                 lambda: client.channel("same").broadcast("no")):
                        with self.assertRaises(ConnektError) as exc:
                            call()
                        self.assertEqual(exc.exception.code, "APP_ID_MISMATCH")
                finally:
                    client.close()

    def test_sidecar_spawn_and_full_bidirectional_flow(self) -> None:
        with spawn_daemon(
            binary_path=DAEMON_BIN,
            listen="127.0.0.1:0",
            no_adb=True,
            no_usbmux=True,
            no_udp_discovery=True,
        ) as daemon:
            client = daemon.client
            health = client.health()
            self.assertEqual(health["status"], "ok")
            self.assertEqual(health["online_peers"], 0)

            peer_online = threading.Event()
            client.on_peers_changed(lambda peers: peer_online.set() if len(peers) == 1 else None)

            # Connect a simulated Android device to `/ws` using our pure-stdlib WebSocket client.
            dev_ws = SimpleWebSocket.connect(daemon.ready["device_ws_url"])
            dev_got_resp = threading.Event()
            dev_resp_holder = []
            notices = queue.Queue()
            dev_stream_done = threading.Event()
            dev_stream_buf = bytearray()
            dev_stream_meta = {}
            dev_stream_sid = [0]
            dev_reject_done = threading.Event()
            dev_reject_hdr = {}

            def _dev_loop() -> None:
                while True:
                    item = dev_ws.recv()
                    if item is None:
                        break
                    opcode, raw = item
                    if opcode != OPCODE_BINARY:
                        continue
                    ftype, _, req_id, stream_id, hdr, payload = decode_frame(raw)
                    if ftype == 0x10 and hdr.get("ch") == "notice":
                        notices.put(payload)
                    elif ftype == 0x11 and hdr.get("ch") == "echo":
                        dev_ws.send_binary(
                            encode_frame(
                                0x12,
                                {"src": "pydev/com.demo", "dst": "pc", "ch": "echo"},
                                b"py-device:" + payload,
                                req_id=req_id,
                            )
                        )
                    elif ftype == 0x12 and req_id == 91:
                        dev_resp_holder.append(payload)
                        dev_got_resp.set()
                    elif ftype == 0x20 and hdr.get("ch") == "py_stream":
                        dev_stream_sid[0] = stream_id
                        dev_stream_meta.update(hdr.get("meta") or {})
                    elif ftype == 0x21 and stream_id == dev_stream_sid[0]:
                        dev_stream_buf.extend(payload)
                    elif ftype == 0x22 and stream_id == dev_stream_sid[0]:
                        dev_stream_done.set()
                    elif ftype == 0x22 and stream_id == 61:
                        dev_reject_hdr.update(hdr)
                        dev_reject_done.set()

            dev_thread = threading.Thread(target=_dev_loop, daemon=True)
            dev_thread.start()

            dev_ws.send_binary(
                encode_frame(
                    0x01,
                    {
                        "peer_id": "pydev/com.demo",
                        "device_id": "dev-py",
                        "package_name": "com.demo",
                        "app_name": "Py Test App",
                        "process_name": "com.demo",
                        "pid": 202,
                        "platform": "android",
                        "model": "Pixel",
                        "manufacturer": "Google",
                        "os_version": "15",
                        "transport": "lan",
                        "sdk_version": "0.1.0",
                    },
                )
            )

            self.assertTrue(peer_online.wait(timeout=3.0))
            self.assertEqual(len(client.peers), 1)
            peer_id = client.peers[0].peer_id
            self.assertEqual(peer_id, "pydev/com.demo")

            # 1. PC -> Device RPC via channel handle returns unified Payload (text & non-UTF-8 binary).
            echo_ch = client.channel("echo")
            self.assertEqual(echo_ch.request_to(peer_id, "hello-py").text, "py-device:hello-py")
            self.assertEqual(echo_ch.request_to(peer_id, timeout_ms=1000).text, "py-device:")
            raw_bin = b"\x00\xff\xfe\x42"
            self.assertEqual(echo_ch.request_to(peer_id, raw_bin).bytes, b"py-device:" + raw_bin)

            # 1b. One recipient, explicit broadcast, and a runtime destination.
            notice = client.channel("notice")
            self.assertEqual(notice.send_to(peer_id, "hi-one"), 1)
            self.assertEqual(notice.broadcast(Payload.of("hi-all")), 1)
            destination = Target.ALL
            self.assertEqual(notice.send_to(destination, "hi-dynamic"), 1)

            # 1c. Multicast via list/tuple of targets (dedups & skips offline targets).
            self.assertEqual(
                notice.send_to([peer_id, peer_id, "missing/peer"], "hi-subset"),
                1,
            )
            self.assertCountEqual(
                [notices.get(timeout=2) for _ in range(4)],
                [b"hi-one", b"hi-all", b"hi-dynamic", b"hi-subset"],
            )

            # 2. Device -> PC unidirectional DATA via channel handle.
            got_log = threading.Event()
            log_msgs = []
            log_sub = client.channel("log").on_message(
                lambda m: (log_msgs.append(f"{m.src}:{m.text}"), got_log.set())
            )
            dev_ws.send_binary(
                encode_frame(0x10, {"src": peer_id, "dst": "pc", "ch": "log"}, b"from-android")
            )
            self.assertTrue(got_log.wait(timeout=3.0))
            self.assertEqual(log_msgs, ["pydev/com.demo:from-android"])
            log_sub.cancel()

            # The device and the control client have separate sockets. Register both
            # handlers before a download on the same control socket. Receipt of that
            # download proves the Hub processed both registrations.
            req_sub = client.channel("mock").on_request(lambda req: Payload.of(f"py-mock:{req.text}"))
            py_up_done = threading.Event()
            py_up_chunks = []

            def _on_py_up(stream) -> None:
                if stream.meta.get("allow") != "yes":
                    stream.reject("denied by meta")
                    return
                for c in stream:
                    py_up_chunks.append(c.bytes)
                py_up_done.set()

            up_sub = client.channel("py_up").on_stream(_on_py_up)

            # 3. PC -> Device binary streaming (`with open_stream(...) as s:`).
            with client.channel("py_stream").open_stream(peer_id, meta={"fmt": "raw"}) as s:
                s.write("py-part1+")
                s.write(b"py-part2")
            self.assertTrue(dev_stream_done.wait(timeout=3.0))
            self.assertEqual(dev_stream_meta, {"fmt": "raw"})
            self.assertEqual(bytes(dev_stream_buf), b"py-part1+py-part2")

            # 4. Device -> PC RPC handled by Python client `on_request`.
            dev_ws.send_binary(
                encode_frame(
                    0x11, {"src": peer_id, "dst": "pc", "ch": "mock"}, b"/v1/health", req_id=91
                )
            )
            self.assertTrue(dev_got_resp.wait(timeout=3.0))
            self.assertEqual(dev_resp_holder, [b"py-mock:/v1/health"])
            req_sub.cancel()

            # 5. Offline peer raises structured ConnektError.
            with self.assertRaises(ConnektError) as ctx:
                client.channel("log").send_to("missing/app", "hi")
            self.assertEqual(ctx.exception.code, "PEER_OFFLINE")

            # 6. Device -> PC streaming with early reject on bad meta & iteration on good meta.
            # 6a. Bad meta -> STREAM_REJECTED back to device.
            dev_ws.send_binary(
                encode_frame(0x20, {"src": peer_id, "dst": "pc", "ch": "py_up", "meta": {"allow": "no"}}, stream_id=61)
            )
            self.assertTrue(dev_reject_done.wait(timeout=3.0))
            self.assertEqual(dev_reject_hdr.get("err_code"), "STREAM_REJECTED")
            self.assertEqual(dev_reject_hdr.get("err_msg"), "denied by meta")

            # 6b. Good meta -> received cleanly (odd client stream ID).
            dev_ws.send_binary(
                encode_frame(0x20, {"src": peer_id, "dst": "pc", "ch": "py_up", "meta": {"allow": "yes"}}, stream_id=63)
            )
            dev_ws.send_binary(encode_frame(0x21, None, b"hello-", stream_id=63))
            dev_ws.send_binary(encode_frame(0x21, None, b"stream", stream_id=63))
            dev_ws.send_binary(encode_frame(0x22, None, b"", stream_id=63))
            self.assertTrue(py_up_done.wait(timeout=3.0))
            self.assertEqual(b"".join(py_up_chunks), b"hello-stream")
            up_sub.cancel()

            dev_ws.close()

    def test_inbound_stream_cancel_and_reject_never_block_when_queue_full(self) -> None:
        from connekt.client import InboundStream

        terminated = []

        class _StubClient:
            def _terminate_inbound_stream(self, stream: InboundStream, code: str, reason: str) -> None:
                terminated.append((stream.stream_id, code, reason))

        stream = InboundStream(_StubClient(), stream_id=2, src="dev/app", channel="files", meta={}, max_buffered_chunks=4)
        # Fill the inbound receive buffer completely.
        for i in range(4):
            stream._push_chunk(f"chunk-{i}".encode())

        # Spawn a 5th push that blocks waiting for buffer space.
        push_done = threading.Event()

        def _blocked_push() -> None:
            stream._push_chunk(b"chunk-4")
            push_done.set()

        t = threading.Thread(target=_blocked_push, daemon=True)
        t.start()
        time.sleep(0.05)
        self.assertFalse(push_done.is_set(), "5th chunk should block while queue is full")

        # Calling cancel() MUST NOT deadlock on the full queue and MUST wake the blocked pusher!
        t0 = time.monotonic()
        stream.cancel("stop now")
        elapsed = time.monotonic() - t0
        self.assertLess(elapsed, 0.5, "cancel() must complete immediately even when queue is full")
        self.assertTrue(push_done.wait(timeout=1.0), "cancel() must unblock waiting _push_chunk")
        self.assertEqual(terminated, [(2, "STREAM_CANCELLED", "stop now")])
        self.assertEqual(list(stream), [])

    def test_spawn_daemon_missing_binary_early_exit_and_strict_timeout_reaping(self):
        import os
        import stat
        import tempfile

        from connekt.sidecar import spawn_daemon

        # 1. Missing binary raises ConnektError(INTERNAL_ERROR) cleanly.
        with self.assertRaises(ConnektError) as ctx_missing:
            spawn_daemon(binary_path="/nonexistent/connekt-hub-bin-xyz", startup_timeout=0.5)
        self.assertEqual(ctx_missing.exception.code, "INTERNAL_ERROR")
        self.assertIn("failed to spawn", ctx_missing.exception.message)

        # 2. Silent child must trigger TIMEOUT promptly (~80ms, never waiting for child exit).
        with tempfile.NamedTemporaryFile("w", suffix=".sh", delete=False) as tf:
            tf.write("#!/bin/sh\nexec sleep 5\n")
            hang_script = tf.name
        os.chmod(hang_script, stat.S_IRWXU)
        try:
            t0 = time.monotonic()
            with self.assertRaises(ConnektError) as ctx_timeout:
                spawn_daemon(binary_path=hang_script, startup_timeout=0.08)
            elapsed = time.monotonic() - t0
            self.assertEqual(ctx_timeout.exception.code, "TIMEOUT")
            self.assertLess(
                elapsed,
                1.5,
                f"80ms startup_timeout must not block waiting for silent child (took {elapsed:.3f}s)",
            )
        finally:
            os.unlink(hang_script)

        # 3. Child exiting immediately with stderr raises INTERNAL_ERROR with stderr message.
        with tempfile.NamedTemporaryFile("w", suffix=".sh", delete=False) as tf:
            tf.write("#!/bin/sh\necho 'py-boom' >&2\nexit 3\n")
            exit_script = tf.name
        os.chmod(exit_script, stat.S_IRWXU)
        try:
            with self.assertRaises(ConnektError) as ctx_exit:
                spawn_daemon(binary_path=exit_script, startup_timeout=5.0)
            self.assertEqual(ctx_exit.exception.code, "INTERNAL_ERROR")
            self.assertIn("exited early", ctx_exit.exception.message)
            self.assertIn("py-boom", ctx_exit.exception.message)
        finally:
            os.unlink(exit_script)


if __name__ == "__main__":
    unittest.main()
