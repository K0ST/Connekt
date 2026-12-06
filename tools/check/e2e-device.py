#!/usr/bin/env python3
"""Automated end-to-end regression runner against real Android devices/emulators.

Uses the zero-dependency Python SDK (`clients/python/connekt`) and spawns
`connekt-hub` on an ephemeral localhost port to verify the entire live stack
over USB ADB reverse:
  1. Live ADB peer discovery & handshake
  2. Bidirectional RPC (`echo` UTF-8 + binary, `device_info`)
  3. Unicast and multicast to the selected device (global broadcast is opt-in)
  4. Device -> PC real-time `on_message` (`trigger_log`)
  5. Peer-to-Peer relay RPC (`relay_test`, when >= 2 peers online)
  6. PC -> Android binary stream (1 MiB default) + exact CRC32 verification
  7. PC -> Android early `meta` rejection (`STREAM_REJECTED`)
  8. Android -> PC binary stream, receipt integrity, delayed rejection and missing receipts

Usage:
  python3 tools/check/e2e-device.py [--launch] [--install] [--serial SERIAL] [--stream-kb 1024]
"""

import argparse
import json
import os
import pathlib
import subprocess
import sys
import threading
import time
import uuid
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


def maybe_install_and_launch(serial, install: bool, launch: bool, primary_app):
    if install:
        for pkg, apk in ((APP_A_PKG, APP_A_APK), (APP_B_PKG, APP_B_APK)):
            if not apk.exists():
                raise SystemExit(f"APK not found: {apk}. Run ./tools/check/check-all.sh first.")
            print(f"[setup] Installing {pkg} on {serial}...")
            run_adb(["install", "-r", "-t", str(apk)], serial=serial, check=True)

    if launch:
        # Launch the transfer target last so it stays in the foreground.
        order = (APP_B_PKG, APP_A_PKG) if primary_app == "a" else (APP_A_PKG, APP_B_PKG)
        for pkg in order:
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
    ap.add_argument("--primary-app", choices=("a", "b"), help="Choose the transfer target and launch it last")
    ap.add_argument("--broadcast-all", action="store_true", help="Also broadcast a test notice to ALL connected devices")
    ap.add_argument("--install", action="store_true", help="Install demo-app appA/appB Debug APKs first")
    ap.add_argument("--launch", action="store_true", help="Launch installed demo-app activities before testing")
    ap.add_argument("--daemon-bin", default=str(DEFAULT_DAEMON_BIN), help="Path to connekt-hub binary")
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

    maybe_install_and_launch(serial, install=args.install, launch=args.launch, primary_app=args.primary_app)

    print(f"==> Starting Connekt live E2E regression on device '{serial}'...")
    runner = TestRunner()

    with spawn_daemon(
        binary_path=str(daemon_bin),
        listen="127.0.0.1:0",
        no_adb=False,
        no_usbmux=True,
        no_bonjour=True,
        no_udp_discovery=True,
    ) as daemon:
        client = daemon.client

        # Wait for peers belonging to the target serial (give second app up to 2.5s if launched).
        deadline = time.time() + args.timeout
        peers = []
        first_seen_at = None
        while time.time() < deadline:
            all_peers = client.refresh_peers()
            matched = [
                p for p in all_peers
                if p.serial == serial and p.package_name in (APP_A_PKG, APP_B_PKG)
            ]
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

        # Some phones freeze background apps while their socket still looks connected.
        preferred = APP_A_PKG if args.primary_app == "a" else APP_B_PKG
        if args.primary_app:
            candidates = [p for p in peers if p.package_name == preferred]
            if not candidates:
                print(f"ERROR: Requested app {preferred} is not connected. Re-run with --install --launch.")
                return 1
        else:
            candidates = [p for p in peers if p.active_transport == "adb"] or peers
        primary = next((p for p in candidates if args.launch and p.package_name == preferred), candidates[0])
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

        # 3. Scope all notices to the selected demo apps unless explicitly requested.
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

            targets = Target.ALL if args.broadcast_all else [p.peer_id for p in peers]
            n_all = client.channel("notice").send(targets, "e2e-broadcast")
            if args.broadcast_all:
                assert n_all >= len(peers), f"expected >= {len(peers)}, got {n_all}"
            else:
                assert n_all == len(peers), f"expected {len(peers)}, got {n_all}"
            scope = "broadcast" if args.broadcast_all else "selected_apps"
            return f"unicast={n1}, subset={n_sub}, {scope}={n_all}"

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

        def send_and_wait_for_receipt(payload, meta):
            receipt_id = uuid.uuid4().hex
            done = threading.Event()
            receipt = {}

            def on_receipt(msg):
                if msg.src != primary.peer_id:
                    return
                body = json.loads(msg.text)
                if body.get("receipt_id") == receipt_id:
                    receipt.update(body)
                    done.set()

            sub = client.channel("stream_receipt").on_message(on_receipt)
            try:
                try:
                    with client.channel("stream_demo").open_stream(
                        primary.peer_id, meta={**meta, "receipt_id": receipt_id}
                    ) as stream:
                        stream.write(payload)
                        if meta.get("reject") == "true":
                            deadline = time.monotonic() + 4
                            while not stream.is_closed and time.monotonic() < deadline:
                                time.sleep(0.01)
                            assert stream.is_closed, "remote did not stop the rejected stream"
                            stream.write(b"x")
                            raise AssertionError("rejected stream still accepts writes")
                except ConnektError as exc:
                    if exc.code != "STREAM_REJECTED" or meta.get("reject") != "true":
                        raise
                assert done.wait(timeout=8.0), "Missing Android receipt. Reinstall the current demo APKs."
                return receipt
            finally:
                sub.cancel()

        # 6. PC -> Android binary stream + exact CRC32 verification
        def test_pc_to_android_stream():
            size_bytes = args.stream_kb * 1024
            pattern = bytes(((i * 31 + 17) & 0xFF) for i in range(256))
            payload = pattern * (size_bytes // len(pattern))
            expected_crc = crc32_hex(payload)
            t0 = time.perf_counter()
            last = send_and_wait_for_receipt(
                payload, {"mime": "application/octet-stream", "filename": "e2e-upload.bin", "size": str(size_bytes)}
            )
            elapsed_s = max(time.perf_counter() - t0, 1e-4)
            assert last.get("ok") is True, f"unexpected receipt: {last}"
            assert last.get("bytes") == size_bytes, f"byte mismatch: {last.get('bytes')} != {size_bytes}"
            assert last.get("crc32") == expected_crc, f"CRC32 mismatch: {last.get('crc32')} != {expected_crc}"
            mbps = (size_bytes / (1024 * 1024)) / elapsed_s
            return f"{size_bytes // 1024} KiB, crc={expected_crc}, {mbps:.1f} MiB/s including receipt"

        runner.run("6. pc_to_android_stream_crc32", test_pc_to_android_stream)

        # 7. PC -> Android early meta rejection
        def test_pc_to_android_reject():
            receipt = send_and_wait_for_receipt(
                b"x" * 65536, {"mime": "video/mp4", "reject": "true", "filename": "blocked.mp4"}
            )
            assert receipt.get("ok") is False, f"expected rejection from Android: {receipt}"
            assert "rejected by meta flag" in receipt.get("error", ""), f"unexpected rejection: {receipt}"
            short = send_and_wait_for_receipt(b"short", {"filename": "truncated.bin", "size": "12"})
            assert short.get("ok") is False and short.get("status") == "ERROR", short
            return "device_status=REJECTED, truncated=ERROR"

        runner.run("7. pc_to_android_early_reject", test_pc_to_android_reject)

        # 8. A local close must never be mistaken for confirmation from the other end.
        def test_android_to_pc_stream_and_reject():
            received = {}

            def on_stream(stream):
                fname = stream.meta["filename"]
                receipt = {"receipt_id": stream.meta["receipt_id"]}
                if stream.meta.get("mime") == "video/mp4":
                    if fname == "slow-deny.mp4":
                        time.sleep(0.080)
                    reason = "e2e policy blocked video/mp4"
                    stream.reject(reason)
                    receipt.update(ok=False, error=reason)
                else:
                    data = b"".join(chunk.bytes for chunk in stream)
                    received[fname] = data
                    if fname == "no-receipt.bin":
                        return
                    if fname == "e2e-down.bin":
                        time.sleep(0.080)
                    receipt.update(ok=True, bytes=len(data), crc32=crc32_hex(data))
                    if fname == "bad-crc.bin":
                        receipt["crc32"] = "ffffffff"
                client.channel("stream_receipt").send(stream.src, json.dumps(receipt))

            def push(filename, **kwargs):
                request = json.dumps({"filename": filename, **kwargs})
                reply = client.channel("stream_push").request(primary.peer_id, request, timeout_ms=8000)
                return json.loads(reply.text)

            sub = client.channel("stream_demo").on_stream(on_stream)
            try:
                png_info = push("e2e-sample.png", kind="sample_png")
                assert png_info.get("ok") is True and png_info.get("status") == "RECEIVED", png_info
                png_bytes = received["e2e-sample.png"]
                assert png_bytes.startswith(b"\x89PNG\r\n\x1a\n"), "invalid PNG magic header"
                assert len(png_bytes) == png_info["bytes"], "PNG byte length mismatch"
                assert crc32_hex(png_bytes) == png_info["crc32"], "PNG CRC32 mismatch"

                bin_info = push("e2e-down.bin", size_kb=256)
                assert bin_info.get("ok") is True and bin_info.get("status") == "RECEIVED", bin_info
                bin_bytes = received["e2e-down.bin"]
                assert len(bin_bytes) == 256 * 1024, "256 KiB byte length mismatch"
                assert crc32_hex(bin_bytes) == bin_info["crc32"], "256 KiB CRC32 mismatch"

                for filename in ("deny.mp4", "slow-deny.mp4"):
                    result = push(filename, size_kb=256, mime="video/mp4")
                    assert result.get("ok") is False and result.get("status") == "REJECTED", result
                    assert "e2e policy blocked" in result.get("error", ""), result

                mismatch = push("bad-crc.bin", size_kb=1)
                assert mismatch.get("ok") is False and mismatch.get("status") == "ERROR", mismatch
                missing = push("no-receipt.bin", size_kb=1)
                assert missing.get("ok") is False and missing.get("status") == "UNCONFIRMED", missing
                assert len(received["no-receipt.bin"]) == 1024, "legacy receiver never received data"

                return (
                    f"png={len(png_bytes)}B crc={png_info['crc32']}, bin=256KiB crc={bin_info['crc32']}, "
                    "reject=OK (0/80 ms), bad CRC=ERROR, missing receipt=UNCONFIRMED"
                )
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
