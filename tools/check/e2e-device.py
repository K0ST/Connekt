#!/usr/bin/env python3
"""Automated end-to-end regression runner against real Android devices/emulators.

Uses the zero-dependency Python SDK (`clients/python/connekt`) and spawns
`connekt-daemon` on an ephemeral localhost port to verify the entire live stack
over USB ADB reverse:
  1. Live ADB peer discovery & handshake
  2. Bidirectional RPC (`echo` UTF-8 + binary, `device_info`)
  3. Unicast, subset multicast & broadcast `send()`
  4. Device -> PC real-time `on_message` (`trigger_log`)
  5. Peer-to-Peer relay RPC (`relay_test`, when >= 2 peers online)
  6. PC -> Android binary stream (1 MiB default) + exact CRC32 verification
  7. PC -> Android early `meta` rejection (`STREAM_REJECTED`)
  8. Android -> PC binary stream (PNG + 256 KiB) + exact CRC32 + early PC reject

Usage:
  python3 tools/e2e-device.py [--launch] [--install] [--serial SERIAL] [--stream-kb 1024]
"""

import argparse
import json
import os
import pathlib
import subprocess
import sys
import threading
import time
import zlib

ROOT_DIR = pathlib.Path(__file__).resolve().parents[2]
PY_SDK_DIR = ROOT_DIR / "clients" / "python"
if str(PY_SDK_DIR) not in sys.path:
    sys.path.insert(0, str(PY_SDK_DIR))

from connekt import ConnektError, Target, spawn_daemon  # noqa: E402

DEFAULT_DAEMON_BIN = ROOT_DIR / "server" / "target" / "debug" / "connekt-hub"
APP_A_PKG = "dev.mobra.connekt.demo.appa"
APP_B_PKG = "dev.mobra.connekt.demo.appb"
APP_A_APK = ROOT_DIR / "examples" / "android-demo" / "demo-app" / "build" / "outputs" / "apk" / "appA" / "debug" / "demo-app-appA-debug.apk"
APP_B_APK = ROOT_DIR / "examples" / "android-demo" / "demo-app" / "build" / "outputs" / "apk" / "appB" / "debug" / "demo-app-appB-debug.apk"


def crc32_hex(data: bytes) -> str:
    return f"{zlib.crc32(data) & 0xFFFFFFFF:08x}"


def run_adb(args, serial=None, check=True, timeout=30):
    cmd = ["adb"]
    if serial:
        cmd.extend(["-s", serial])
    cmd.extend(args)
    try:
        return subprocess.run(cmd, capture_output=True, text=True, check=check, timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        raise SystemExit(
            f"ERROR: `{' '.join(cmd)}` timed out after {timeout}s. "
            "Unlock the device / accept any USB install confirmation prompt, or re-run without --install."
        ) from exc


def list_adb_devices():
    res = run_adb(["devices"], check=True)
    devices = []
    for line in res.stdout.splitlines()[1:]:
        parts = line.strip().split()
        if len(parts) >= 2 and parts[1] == "device":
            devices.append(parts[0])
    return devices


def maybe_install_and_launch(serial, install: bool, launch: bool):
    if install:
        for pkg, apk in ((APP_A_PKG, APP_A_APK), (APP_B_PKG, APP_B_APK)):
            if not apk.exists():
                raise SystemExit(f"APK not found: {apk}. Run ./tools/check/check-all.sh first.")
            print(f"[setup] Installing {pkg} on {serial}...")
            run_adb(["install", "-r", "-t", str(apk)], serial=serial, check=True)

    if launch:
        for pkg in (APP_A_PKG, APP_B_PKG):
            check_pkg = run_adb(["shell", "pm", "path", pkg], serial=serial, check=False)
            if check_pkg.returncode == 0 and check_pkg.stdout.strip():
                print(f"[setup] Launching {pkg} on {serial}...")
                run_adb(
                    ["shell", "am", "start", "-n", f"{pkg}/dev.mobra.connekt.demo.MainActivity"],
                    serial=serial,
                    check=False,
                )
                time.sleep(0.4)


class TestRunner:
    def __init__(self):
        self.results = []

    def run(self, name: str, fn):
        t0 = time.perf_counter()
        try:
            detail = fn()
            ms = (time.perf_counter() - t0) * 1000.0
            self.results.append(("PASS", name, ms, detail or ""))
            print(f"  [PASS] {name:<34s} {ms:7.1f} ms  {detail or ''}")
        except SkipTest as exc:
            ms = (time.perf_counter() - t0) * 1000.0
            self.results.append(("SKIP", name, ms, str(exc)))
            print(f"  [SKIP] {name:<34s} {ms:7.1f} ms  {exc}")
        except Exception as exc:
            ms = (time.perf_counter() - t0) * 1000.0
            self.results.append(("FAIL", name, ms, str(exc)))
            print(f"  [FAIL] {name:<34s} {ms:7.1f} ms  {exc}")

    @property
    def failed(self) -> int:
        return sum(1 for s, _, _, _ in self.results if s == "FAIL")


class SkipTest(Exception):
    pass


def main() -> int:
    ap = argparse.ArgumentParser(description="Connekt automated real-device E2E regression runner")
    ap.add_argument("--serial", default=None, help="ADB device serial (default: first online device)")
    ap.add_argument("--install", action="store_true", help="Install demo-app appA/appB Debug APKs first")
    ap.add_argument("--launch", action="store_true", help="Launch installed demo-app activities before testing")
    ap.add_argument("--daemon-bin", default=str(DEFAULT_DAEMON_BIN), help="Path to connekt-daemon binary")
    ap.add_argument("--stream-kb", type=int, default=1024, help="PC->Android stream test size in KiB (default: 1024)")
    ap.add_argument("--timeout", type=float, default=15.0, help="Peer discovery timeout in seconds")
    args = ap.parse_args()

    devices = list_adb_devices()
    if not devices:
        print("ERROR: No online Android devices/emulators found via `adb devices`.")
        print("Plug in a phone with USB debugging enabled or start an emulator, then re-run.")
        return 2

    serial = args.serial or devices[0]
    if serial not in devices:
        print(f"ERROR: Requested serial '{serial}' not found in online devices: {devices}")
        return 2

    daemon_bin = pathlib.Path(args.daemon_bin)
    if not daemon_bin.exists():
        print(f"[setup] Building connekt-hub ({daemon_bin})...")
        subprocess.run(
            ["cargo", "build", "--manifest-path", str(ROOT_DIR / "server" / "Cargo.toml"), "-p", "connekt-hub"],
            check=True,
        )

    maybe_install_and_launch(serial, install=args.install, launch=args.launch)

    print(f"==> Starting Connekt live E2E regression on device '{serial}'...")
    runner = TestRunner()

    with spawn_daemon(
        binary_path=str(daemon_bin),
        listen="127.0.0.1:0",
        no_adb=False,
        no_udp_discovery=True,
    ) as daemon:
        client = daemon.client

        # Wait for peers belonging to the target serial (give second app up to 2.5s if launched).
        deadline = time.time() + args.timeout
        peers = []
        first_seen_at = None
        while time.time() < deadline:
            all_peers = client.refresh_peers()
            matched = [p for p in all_peers if p.serial == serial] or (all_peers if not args.serial else [])
            if matched:
                peers = matched
                if len(matched) >= 2:
                    break
                if first_seen_at is None:
                    first_seen_at = time.time()
                elif time.time() - first_seen_at >= 2.5:
                    break
            time.sleep(0.25)

        if not peers:
            print(f"ERROR: No Connekt demo peers connected within {args.timeout:.0f}s.")
            print("Tip: Re-run with `--launch` (or `--install --launch`) so demo-app connects automatically.")
            return 1

        primary = next((p for p in peers if p.active_transport == "adb"), peers[0])
        secondary = next((p for p in peers if p.peer_id != primary.peer_id), None)
        print(
            f"[info] Online peers ({len(peers)}): "
            + ", ".join(f"{p.app_name or p.peer_id} [{p.active_transport}]" for p in peers)
        )

        # 1. Peer discovery
        def test_peer_discovery():
            assert len(peers) >= 1
            assert primary.peer_id
            assert primary.active_transport in ("adb", "lan")
            return f"primary={primary.peer_id} ({primary.active_transport}), total={len(peers)}"

        runner.run("1. peer_discovery", test_peer_discovery)

        # 2. RPC echo (UTF-8 + binary) & device_info
        def test_rpc():
            reply = client.channel("echo").request(primary.peer_id, "e2e-ping", timeout_ms=5000)
            assert reply.text.endswith("-echo:e2e-ping"), f"unexpected echo: {reply.text!r}"

            raw_bin = bytes([0x00, 0xFF, 0xFE, 0x42, 0x13, 0x37])
            bin_reply = client.channel("bench_echo").request(primary.peer_id, raw_bin, timeout_ms=5000)
            assert bin_reply.bytes == raw_bin, "binary bench_echo mismatch"

            info_reply = client.channel("device_info").request(primary.peer_id, "", timeout_ms=5000)
            info = json.loads(info_reply.text)
            assert info.get("peer_id") == primary.peer_id, f"peer_id mismatch: {info}"
            return f"model={info.get('model')} sdk={info.get('sdk_int')}"

        runner.run("2. rpc_echo_and_device_info", test_rpc)

        # 3. Unicast, subset multicast & broadcast send
        def test_multicast_send():
            n1 = client.channel("notice").send(primary.peer_id, "e2e-unicast")
            assert n1 == 1, f"expected 1, got {n1}"

            subset = [primary.peer_id, primary.peer_id, "offline/missing"]
            expected_n = 1
            if secondary is not None:
                subset.append(secondary.peer_id)
                expected_n = 2
            n_sub = client.channel("notice").send(subset, "e2e-multicast")
            assert n_sub == expected_n, f"expected {expected_n}, got {n_sub}"

            n_all = client.channel("notice").send(Target.ALL, "e2e-broadcast")
            assert n_all >= len(peers), f"expected >= {len(peers)}, got {n_all}"
            return f"unicast={n1}, subset={n_sub}, broadcast={n_all}"

        runner.run("3. multicast_and_broadcast_send", test_multicast_send)

        # 4. Device -> PC unidirectional DATA via trigger_log
        def test_device_to_pc_data():
            got = threading.Event()
            seen = []
            token = f"e2e-{int(time.time() * 1000)}"
            sub = client.channel("log").on_message(
                lambda m: (seen.append(m.text), got.set()) if token in m.text else None
            )
            try:
                res = client.channel("trigger_log").request(primary.peer_id, token, timeout_ms=5000)
                assert res.text == "ok", f"unexpected trigger_log reply: {res.text!r}"
                assert got.wait(timeout=4.0), "timed out waiting for log DATA frame"
                return f"received='{seen[0]}'"
            finally:
                sub.cancel()

        runner.run("4. device_to_pc_data", test_device_to_pc_data)

        # 5. Peer-to-Peer relay RPC
        def test_p2p_relay():
            if secondary is None:
                raise SkipTest("only 1 demo peer online (install both appA & appB to run P2P relay)")
            req_body = json.dumps({"target": secondary.peer_id, "text": "e2e-p2p-hop"})
            reply = client.channel("relay_test").request(primary.peer_id, req_body, timeout_ms=6000)
            assert reply.text.endswith("-echo:e2e-p2p-hop"), f"unexpected relay reply: {reply.text!r}"
            return f"{primary.peer_id} -> {secondary.peer_id} => {reply.text}"

        runner.run("5. peer_to_peer_relay_rpc", test_p2p_relay)

        # 6. PC -> Android zero-copy binary stream + exact CRC32 verification
        def test_pc_to_android_stream():
            size_bytes = args.stream_kb * 1024
            payload = bytes(((i * 31 + 17) & 0xFF) for i in range(size_bytes))
            expected_crc = crc32_hex(payload)
            t0 = time.perf_counter()
            with client.channel("stream_demo").open_stream(
                primary.peer_id,
                meta={"mime": "application/octet-stream", "filename": "e2e-upload.bin"},
            ) as s:
                s.write(payload)
            elapsed_s = max(time.perf_counter() - t0, 1e-4)

            # Poll stream_last briefly to allow Android coroutine to finalize EOF & CRC32.
            last = {}
            for _ in range(30):
                resp = client.channel("stream_last").request(primary.peer_id, "", timeout_ms=5000)
                last = json.loads(resp.text)
                if last.get("found") and last.get("filename") == "e2e-upload.bin" and last.get("ok"):
                    break
                time.sleep(0.05)

            assert last.get("ok") is True, f"unexpected stream_last: {last}"
            assert last.get("bytes") == size_bytes, f"byte mismatch: {last.get('bytes')} != {size_bytes}"
            assert last.get("crc32") == expected_crc, f"CRC32 mismatch: {last.get('crc32')} != {expected_crc}"
            mbps = (size_bytes / (1024 * 1024)) / elapsed_s
            return f"{size_bytes // 1024} KiB, crc={expected_crc}, {mbps:.1f} MB/s"

        runner.run("6. pc_to_android_stream_crc32", test_pc_to_android_stream)

        # 7. PC -> Android early meta rejection
        def test_pc_to_android_reject():
            rejected = False
            try:
                with client.channel("stream_demo").open_stream(
                    primary.peer_id,
                    meta={"mime": "video/mp4", "reject": "true", "filename": "blocked.mp4"},
                ) as s:
                    s.write(b"x" * 65536)
                    time.sleep(0.15)
                    s.write(b"y" * 65536)
            except ConnektError as exc:
                if exc.code == "STREAM_REJECTED":
                    rejected = True
                else:
                    raise

            last = json.loads(client.channel("stream_last").request(primary.peer_id, "", timeout_ms=5000).text)
            assert last.get("status") == "REJECTED" and last.get("ok") is False, f"expected REJECTED on device: {last}"
            return f"device_status={last.get('status')}, pc_saw_error={rejected}"

        runner.run("7. pc_to_android_early_reject", test_pc_to_android_reject)

        # 8. Android -> PC binary stream (real PNG + 256 KiB + early PC reject)
        def test_android_to_pc_stream_and_reject():
            received = {}
            done_events = {
                "e2e-sample.png": threading.Event(),
                "e2e-down.bin": threading.Event(),
            }

            def _on_stream(stream):
                mime = stream.meta.get("mime", "")
                fname = stream.meta.get("filename", "")
                if mime == "video/mp4":
                    stream.reject("e2e policy blocked video/mp4")
                    return
                buf = bytearray()
                for chunk in stream:
                    buf.extend(chunk.bytes)
                received[fname] = bytes(buf)
                if fname in done_events:
                    done_events[fname].set()

            sub = client.channel("stream_demo").on_stream(_on_stream)
            try:
                # 8a. Sample PNG badge rendered by Android
                png_req = json.dumps({"kind": "sample_png", "filename": "e2e-sample.png"})
                png_info = json.loads(client.channel("stream_push").request(primary.peer_id, png_req, timeout_ms=8000).text)
                assert png_info.get("ok") is True, f"sample_png push failed: {png_info}"
                assert done_events["e2e-sample.png"].wait(timeout=5.0), "timed out waiting for PNG stream"
                png_bytes = received["e2e-sample.png"]
                assert png_bytes.startswith(b"\x89PNG\r\n\x1a\n"), "invalid PNG magic header"
                assert len(png_bytes) == png_info["bytes"], "PNG byte length mismatch"
                assert crc32_hex(png_bytes) == png_info["crc32"], "PNG CRC32 mismatch"

                # 8b. 256 KiB synthetic stream
                bin_req = json.dumps({"kind": "synthetic", "size_kb": 256, "mime": "application/octet-stream", "filename": "e2e-down.bin"})
                bin_info = json.loads(client.channel("stream_push").request(primary.peer_id, bin_req, timeout_ms=8000).text)
                assert bin_info.get("ok") is True, f"synthetic push failed: {bin_info}"
                assert done_events["e2e-down.bin"].wait(timeout=5.0), "timed out waiting for synthetic stream"
                bin_bytes = received["e2e-down.bin"]
                assert len(bin_bytes) == 256 * 1024, "256 KiB byte length mismatch"
                assert crc32_hex(bin_bytes) == bin_info["crc32"], "256 KiB CRC32 mismatch"

                # 8c. Early reject from PC on video/mp4
                rej_req = json.dumps({"kind": "synthetic", "size_kb": 256, "mime": "video/mp4", "filename": "deny.mp4"})
                rej_info = json.loads(client.channel("stream_push").request(primary.peer_id, rej_req, timeout_ms=8000).text)
                assert rej_info.get("ok") is False, f"expected PC reject to abort Android stream: {rej_info}"
                assert "e2e policy blocked" in rej_info.get("error", ""), f"unexpected reject error: {rej_info}"

                return f"png={len(png_bytes)}B crc={png_info['crc32']}, bin=256KiB crc={bin_info['crc32']}, reject=OK"
            finally:
                sub.cancel()

        runner.run("8. android_to_pc_stream_and_reject", test_android_to_pc_stream_and_reject)

    passed = sum(1 for s, _, _, _ in runner.results if s == "PASS")
    skipped = sum(1 for s, _, _, _ in runner.results if s == "SKIP")
    failed = runner.failed
    print(f"\n==> E2E Summary: {passed} passed, {skipped} skipped, {failed} failed.")
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
