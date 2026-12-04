"""Integration tests verifying the zero-dependency Python SDK against the real adbcom-daemon binary."""

import json
import pathlib
import struct
import threading
import unittest

from adbcom import AdbcomError, Payload, Target, spawn_daemon
from adbcom._ws import OPCODE_BINARY, SimpleWebSocket

DAEMON_BIN = str(
    pathlib.Path(__file__).resolve().parents[3] / "pc" / "target" / "debug" / "adbcom-daemon"
)


def encode_frame(
    frame_type: int,
    header_obj: dict,
    payload: bytes = b"",
    req_id: int = 0,
    flags: int = 0,
) -> bytes:
    hdr = json.dumps(header_obj).encode("utf-8") if header_obj is not None else b""
    fixed = struct.pack(">2sBBBIIHI", b"AC", 1, frame_type, flags, req_id, 0, len(hdr), len(payload))
    return fixed + hdr + payload


def decode_frame(data: bytes):
    _, _, ftype, flags, req_id, _, hdr_len, payload_len = struct.unpack(">2sBBBIIHI", data[:19])
    hdr = json.loads(data[19 : 19 + hdr_len].decode("utf-8")) if hdr_len else {}
    payload = data[19 + hdr_len : 19 + hdr_len + payload_len]
    return ftype, flags, req_id, hdr, payload


class PythonClientIntegrationTest(unittest.TestCase):
    def test_sidecar_spawn_and_full_bidirectional_flow(self) -> None:
        with spawn_daemon(
            binary_path=DAEMON_BIN,
            listen="127.0.0.1:0",
            no_adb=True,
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

            def _dev_loop() -> None:
                while True:
                    item = dev_ws.recv()
                    if item is None:
                        break
                    opcode, raw = item
                    if opcode != OPCODE_BINARY:
                        continue
                    ftype, _, req_id, hdr, payload = decode_frame(raw)
                    if ftype == 0x11 and hdr.get("ch") == "echo":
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
            self.assertEqual(echo_ch.request(peer_id, "hello-py").text, "py-device:hello-py")
            raw_bin = b"\x00\xff\xfe\x42"
            self.assertEqual(echo_ch.request(peer_id, raw_bin).bytes, b"py-device:" + raw_bin)

            # 1b. Broadcast via Target.ALL.
            self.assertEqual(client.channel("notice").send(Target.ALL, Payload.of("hi-all")), 1)

            # 1c. Multicast via list/tuple of targets (dedups & skips offline targets).
            self.assertEqual(
                client.channel("notice").send([peer_id, peer_id, "missing/peer"], "hi-subset"),
                1,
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

            # 3. Device -> PC RPC handled by Python client `on_request`.
            req_sub = client.channel("mock").on_request(lambda req: Payload.of(f"py-mock:{req.text}"))
            dev_ws.send_binary(
                encode_frame(
                    0x11, {"src": peer_id, "dst": "pc", "ch": "mock"}, b"/v1/health", req_id=91
                )
            )
            self.assertTrue(dev_got_resp.wait(timeout=3.0))
            self.assertEqual(dev_resp_holder, [b"py-mock:/v1/health"])
            req_sub.cancel()

            # 4. Offline peer raises structured AdbcomError.
            with self.assertRaises(AdbcomError) as ctx:
                client.channel("log").send("missing/app", "hi")
            self.assertEqual(ctx.exception.code, "PEER_OFFLINE")

            dev_ws.close()


if __name__ == "__main__":
    unittest.main()
