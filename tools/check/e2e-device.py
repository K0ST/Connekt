#!/usr/bin/env python3
"""Automated end-to-end regression runner against real Android devices/emulators.

Uses the zero-dependency Python SDK (`clients/python/connekt_hub`) and spawns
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
import re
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

from connekt_hub import ConnektError  # noqa: E402
from connekt_hub._process import spawn_daemon  # noqa: E402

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


def maybe_install_and_launch(serial, install: bool, launch: bool, primary_app, *, client=None, timeout=15):
    if install:
        for pkg, apk in ((APP_A_PKG, APP_A_APK), (APP_B_PKG, APP_B_APK)):
            if not apk.exists():
                raise SystemExit(f"APK not found: {apk}. Run ./tools/check/check-all.sh first.")
            print(f"[setup] Installing {pkg} on {serial}...")
            run_adb(["install", "-r", "-t", str(apk)], serial=serial, check=True)

    launched = set()
    if launch:
        # Launch the transfer target last so it stays in the foreground.
        order = (APP_B_PKG, APP_A_PKG) if primary_app == "a" else (APP_A_PKG, APP_B_PKG)
        for pkg in order:
            check_pkg = run_adb(["shell", "pm", "path", pkg], serial=serial, check=False)
            if check_pkg.returncode or not check_pkg.stdout.strip().startswith("package:"):
                print(f"[setup] Cannot find {pkg} on {serial}. Check the installed apps and Android user.")
                continue
            print(f"[setup] Launching {pkg} on {serial}...")
            result = run_adb(
                ["shell", "am", "start", "-W", "-n", f"{pkg}/dev.mobra.connekt.demo.MainActivity"],
                serial=serial,
                check=False,
            )
            # Some Android versions return success even for "Error type 3" on stderr.
            output = (result.stdout + "\n" + result.stderr).strip()
            if result.returncode or any(
                line.strip().startswith(("Error", "Exception", "Security exception")) for line in output.splitlines()
            ):
                print(f"[setup] Could not launch {pkg}: {output or result.returncode}")
                continue
            launched.add(pkg)
            # A phone may freeze the first app as soon as it leaves the foreground.
            # Let it finish the USB handshake before switching to the transfer target.
            if client is not None and pkg == order[0]:
                peers = wait_for_demo_peers(client, serial, timeout, {pkg}, pkg)
                if not any(p.package_name == pkg for p in peers):
                    raise SystemExit(f"ERROR: {pkg} did not connect while in the foreground. "
                                     f"{diagnose_demo_process(serial, pkg)}")
    return launched


def wait_for_demo_peers(client, serial, timeout, launched, primary_pkg):
    """Use one current snapshot. A suspended session retains its serial and last active transport."""
    required = set(launched)
    if primary_pkg:
        required.add(primary_pkg)
    deadline = time.monotonic() + timeout
    first_seen = None
    while True:
        peers = [
            p for p in client.refresh_peers()
            if p.serial == serial and p.package_name in (APP_A_PKG, APP_B_PKG)
            and "adb" in p.transports and p.active_transport == "adb"
        ]
        online = {p.package_name for p in peers}
        now = time.monotonic()
        if peers and required <= online:
            # Without an explicit launch, briefly allow another manually opened demo to join.
            if first_seen is None:
                first_seen = now
            if launched or len(online) == 2 or now - first_seen >= 2.5:
                return peers
        else:
            first_seen = None
        if now >= deadline:
            return peers
        time.sleep(min(0.25, deadline - now))


def diagnose_demo_process(serial, pkg):
    """Best-effort snapshot after discovery fails. Never launch the app or change device settings."""
    unknown = "Could not check the app's process state."
    try:
        result = run_adb(["shell", "pidof", pkg], serial=serial, check=False, timeout=1)
        pid = result.stdout.strip()
        if not pid and not result.stderr.strip() and result.returncode in (0, 1):
            return "The app is not running. Start its debug build and try again."
        if result.returncode or not re.fullmatch(r"[1-9][0-9]*", pid):
            return unknown
        result = run_adb(
            ["shell", "run-as", pkg, "cat", f"/proc/{pid}/cgroup"], serial=serial, check=False, timeout=1
        )
    except (OSError, UnicodeError, subprocess.SubprocessError, SystemExit):
        # run_adb turns timeouts into SystemExit. Preserve the original discovery failure.
        return unknown
    if result.returncode:
        return unknown
    paths = re.findall(r"^[0-9]+:freezer:(/\S*)\r?$", result.stdout, re.MULTILINE)
    if paths == ["/frozen"]:
        app = "a" if pkg == APP_A_PKG else "b"
        return (
            f"Android paused the app in the background (PID {pid}). "
            f"Bring it to the foreground or re-run with --launch --primary-app {app}."
        )
    if paths == ["/"]:
        return f"Found PID {pid}. Check the USB connection and app logs."
    return unknown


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
    ap.add_argument("--require-both", action="store_true", help="Fail if either demo is missing or a case is skipped")
    ap.add_argument("--daemon-bin", default=str(DEFAULT_DAEMON_BIN), help="Path to connekt-hub binary")
    ap.add_argument("--stream-kb", type=int, default=1024, help="PC->Android stream test size in KiB (default: 1024)")
    ap.add_argument("--timeout", type=float, default=15.0, help="Peer discovery timeout in seconds")
    args = ap.parse_args()
    if not __debug__:
        ap.error("These checks require assertions. Unset PYTHONOPTIMIZE and run without -O.")
    if args.stream_kb < 1:
        ap.error("--stream-kb must be positive")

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
            ["cargo", "build", "--manifest-path", str(ROOT_DIR / "server" / "Cargo.toml"), "-p", "connekt-runtime"],
            check=True,
        )

    primary_pkg = {"a": APP_A_PKG, "b": APP_B_PKG}.get(args.primary_app)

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
        launched = maybe_install_and_launch(
            serial, args.install, args.launch, args.primary_app, client=client, timeout=args.timeout
        )
        if args.require_both and args.launch and launched != {APP_A_PKG, APP_B_PKG}:
            print("ERROR: Both demos must launch for the device matrix. Reinstall the debug APKs.")
            return 1
        required = {APP_A_PKG, APP_B_PKG} if args.require_both else launched
        peers = wait_for_demo_peers(client, serial, args.timeout, required, primary_pkg)
        online = {p.package_name for p in peers}
        missing = required - online
        if primary_pkg and primary_pkg not in online:
            missing.add(primary_pkg)
        if not peers or missing:
            if primary_pkg and primary_pkg not in online:
                print(f"ERROR: Requested app {primary_pkg} did not connect over USB within {args.timeout:g}s.")
            elif missing:
                print(f"ERROR: Required apps not connected over USB after {args.timeout:g}s: {', '.join(sorted(missing))}")
            else:
                print(f"ERROR: No demo app connected over USB within {args.timeout:g}s.")
            print(f"Current USB demo apps on {serial}: {', '.join(sorted(online)) or 'none'}")
            # With no requested or successfully launched app, either demo could have been expected.
            for pkg in sorted(missing or {APP_A_PKG, APP_B_PKG}):
                print(f"[diagnostic] {pkg}: {diagnose_demo_process(serial, pkg)}")
            print(f"Check 'adb -s {serial} reverse --list' and ConnektSDK logs.")
            print("Verify the demo and Hub use the same app ID and no other Hub owns the USB port.")
            return 1

        preferred = primary_pkg or (APP_B_PKG if args.launch else None)
        primary = next((p for p in peers if p.package_name == preferred), peers[0])
        secondary = next((p for p in peers if p.package_name != primary.package_name), None)
        print(
            f"[info] Online peers ({len(peers)}): "
            + ", ".join(f"{p.app_name or p.peer_id} [{p.active_transport}]" for p in peers)
        )

        # 1. Peer discovery
        def test_peer_discovery():
            assert len(peers) >= 1
            assert primary.peer_id
            assert primary.active_transport == "adb" and "adb" in primary.transports
            return f"primary={primary.peer_id} ({primary.active_transport}), total={len(peers)}"

        runner.run("1. peer_discovery", test_peer_discovery)

        # 2. RPC echo (UTF-8 + binary) & device_info
        def test_rpc():
            reply = client.channel("echo").request_to(primary.peer_id, "e2e-ping", timeout_ms=5000)
            assert reply.text.endswith("-echo:e2e-ping"), f"unexpected echo: {reply.text!r}"

            raw_bin = bytes([0x00, 0xFF, 0xFE, 0x42, 0x13, 0x37])
            bin_reply = client.channel("bench_echo").request_to(primary.peer_id, raw_bin, timeout_ms=5000)
            assert bin_reply.bytes == raw_bin, "binary bench_echo mismatch"

            info_reply = client.channel("device_info").request_to(primary.peer_id, "", timeout_ms=5000)
            info = json.loads(info_reply.text)
            assert info.get("peer_id") == primary.peer_id, f"peer_id mismatch: {info}"
            return f"model={info.get('model')} sdk={info.get('sdk_int')}"

        runner.run("2. rpc_echo_and_device_info", test_rpc)

        # 3. Scope all notices to the selected demo apps unless explicitly requested.
        def test_multicast_send():
            n1 = client.channel("notice").send_to(primary.peer_id, "e2e-unicast")
            assert n1 == 1, f"expected 1, got {n1}"

            subset = [primary.peer_id, primary.peer_id, "offline/missing"]
            expected_n = 1
            if secondary is not None:
                subset.append(secondary.peer_id)
                expected_n = 2
            n_sub = client.channel("notice").send_to(subset, "e2e-multicast")
            assert n_sub == expected_n, f"expected {expected_n}, got {n_sub}"

            if args.broadcast_all:
                n_all = client.channel("notice").broadcast("e2e-broadcast")
                assert n_all >= len(peers), f"expected >= {len(peers)}, got {n_all}"
            else:
                n_all = client.channel("notice").send_to([p.peer_id for p in peers], "e2e-broadcast")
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
                res = client.channel("trigger_log").request_to(primary.peer_id, token, timeout_ms=5000)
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
            reply = client.channel("relay_test").request_to(primary.peer_id, req_body, timeout_ms=6000)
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
                client.channel("stream_receipt").send_to(stream.src, json.dumps(receipt))

            def push(filename, **kwargs):
                request = json.dumps({"filename": filename, **kwargs})
                reply = client.channel("stream_push").request_to(primary.peer_id, request, timeout_ms=8000)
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
    return int(bool(failed or (args.require_both and skipped)))


if __name__ == "__main__":
    raise SystemExit(main())
