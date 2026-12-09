#!/usr/bin/env python3
"""Exercise paired USB and Wi-Fi connections on macOS.

With no options, simulate usbmuxd locally and use Bonjour to rediscover the Hub
after restart. --loopback supplies its network address for CI without multicast.
For an attached iPhone, install the current Debug Demo, join the Mac's LAN,
then pass --iphone USB_UDID and --bundle-id BUNDLE. To verify a denied permission,
turn off Local Network for the Demo and add --permission-cycle. The script pauses
before recovery so you can turn that one setting back on.
"""
import argparse
import json
import asyncio
import os
from pathlib import Path
import plistlib
import signal
import socket
import struct
import subprocess
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[2]
EXAMPLE = "paired_ios_test_hub"


async def forward(reader, writer):
    try:
        while True:
            data = await reader.read(65536)
            if not data:
                return
            writer.write(data)
            await writer.drain()
    finally:
        writer.close()


async def usbmux(reader, writer, unplugged, phone_port):
    """Implement Apple's Listen and Connect messages; the SDKs handle all Connekt frames."""
    try:
        length, _, _, tag = struct.unpack("<IIII", await reader.readexactly(16))
        if length < 16 or length > 65536:
            return
        request = plistlib.loads(await reader.readexactly(length - 16))

        def send(value):
            body = plistlib.dumps(value)
            writer.write(struct.pack("<IIII", len(body) + 16, 1, 8, tag) + body)

        if request["MessageType"] == "Listen":
            send({"MessageType": "Result", "Number": 0})
            if not unplugged.exists():
                send({"MessageType": "Attached", "DeviceID": 1,
                      "Properties": {"SerialNumber": "test-iphone", "ConnectionType": "USB"}})
                while not unplugged.exists() and not reader.at_eof():
                    await asyncio.sleep(0.05)
                send({"MessageType": "Detached", "DeviceID": 1})
            await reader.read()
        elif request["MessageType"] == "Connect":
            if unplugged.exists() or socket.ntohs(request["PortNumber"]) != phone_port:
                send({"MessageType": "Result", "Number": 3})
                return
            try:
                phone_reader, phone_writer = await asyncio.open_connection("127.0.0.1", phone_port)
            except OSError:
                send({"MessageType": "Result", "Number": 3})
                return
            send({"MessageType": "Result", "Number": 0})
            await asyncio.gather(forward(reader, phone_writer), forward(phone_reader, writer))
    except (OSError, asyncio.IncompleteReadError):
        pass  # Normal when the Hub or phone exits.
    finally:
        writer.close()


async def packet(reader):
    header = await reader.readexactly(16)
    length = struct.unpack_from("<I", header)[0]
    if not 16 <= length <= 65536:
        raise ValueError("invalid usbmuxd packet")
    body = await reader.readexactly(length - 16)
    return header + body, plistlib.loads(body)


async def relay_iphone(reader, writer, serial, port, unplugged, connections, device_ids):
    """Forward macOS usbmuxd's own USB attachment and traffic for the selected phone only."""
    upstream = None
    connections.add(writer)
    try:
        if unplugged.exists():
            return
        raw, request = await packet(reader)
        command = request["MessageType"]
        if command != "Listen" and not (command == "Connect" and request["DeviceID"] in device_ids
                and socket.ntohs(request["PortNumber"]) == port):
            return
        incoming, upstream = await asyncio.open_unix_connection("/var/run/usbmuxd")
        connections.add(upstream)
        upstream.write(raw)
        if command == "Connect":
            await asyncio.gather(forward(incoming, writer), forward(reader, upstream))
            return
        while True:
            raw, event = await packet(incoming)
            kind, ident = event["MessageType"], event.get("DeviceID")
            if kind == "Attached":
                props = event["Properties"]
                if props.get("SerialNumber") != serial or props.get("ConnectionType") != "USB":
                    continue
                device_ids.add(ident)
            elif kind == "Detached":
                if ident not in device_ids:
                    continue
                device_ids.discard(ident)
            elif kind != "Result":
                continue
            writer.write(raw)
            await writer.drain()
    except (OSError, asyncio.IncompleteReadError):
        pass
    finally:
        for stream in (writer, upstream):
            if stream is not None:
                stream.close()
                connections.discard(stream)


async def physical_client(device, bundle, directory, run, mode, connections):
    async def devicectl(*args):
        proc = await asyncio.create_subprocess_exec("xcrun", "devicectl", "device", *args,
            "--timeout", "15", stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
        out, _ = await proc.communicate()
        return proc.returncode, out.decode(errors="replace").strip()

    env = {"CONNEKT_LAB_PAIR_RUN": run, "CONNEKT_LAB_PAIR_STAGE": mode}
    code, out = await devicectl("process", "launch", "--terminate-existing", "--device", device,
                                "--environment-variables", json.dumps(env), bundle)
    if code:
        raise RuntimeError(out)
    target = directory / "iphone.json"
    deadline = asyncio.get_running_loop().time() + 110
    previous = None
    while asyncio.get_running_loop().time() < deadline:
        target.unlink(missing_ok=True)
        code, out = await devicectl("copy", "from", "--device", device, "--domain-type", "appDataContainer",
            "--domain-identifier", bundle, "--source", "Library/Caches/ConnektPairLab.json",
            "--destination", str(target))
        if not code:
            state = json.loads(target.read_text())
            if state["run"] == run and state["stage"] == mode:
                if state != previous:
                    print("iPhone", state["step"], "Wi-Fi", state["wifi"], "active", state["active"],
                          "standby", state["standby"], "paired", state["paired"], state["reason"], flush=True)
                    previous = state
                if state["step"] == "unplug" and not (directory / "unplug").exists():
                    if state["active"] != "usbmux" or "lan" not in state["standby"] or state["paired"] != 1:
                        raise RuntimeError("missing wired and paired wireless links")
                    (directory / "unplug").touch()
                    for stream in list(connections):
                        stream.close()
                if mode == "denied" and state["step"] == "usb-echo-wireless-blocked":
                    if state["active"] != "usbmux" or state["standby"] or state["paired"] != 1:
                        raise RuntimeError("unexpected connections with Local Network disabled")
                    return
                if mode == "enroll" and state["step"] == "wireless-echo" and state["paired"] == 1:
                    return
                if mode == "reopen" and state["step"] == "wireless-echo-and-forgot" and state["paired"] == 0:
                    return
                if state["step"].startswith(("failed", "lost-", "wrong-", "forget-failed")):
                    raise RuntimeError(str(state))
        await asyncio.sleep(0.5)
    raise RuntimeError("Timed out waiting for the iPhone. Last status: " + str(previous or out))


async def run_client(env, mode, port=0):
    products = ROOT / "clients/ios/.build/debug"
    bundle = next((products / name for name in ["ConnektTests.xctest", "ConnektPackageTests.xctest"]
                   if (products / name).exists()), None)
    if bundle is None:
        raise RuntimeError("build the Swift tests before running this check")
    proc = await asyncio.create_subprocess_exec("xcrun", "xctest", "-XCTest",
        "ConnektTests.IntegrationTests/testPairedRustHub", str(bundle), cwd=ROOT, env={
        **env, "CONNEKT_TEST_PAIR_MODE": mode, "CONNEKT_TEST_PAIR_TLS_PORT": str(port)})
    try:
        result = await asyncio.wait_for(proc.wait(), 90)
        completed = Path(env["CONNEKT_TEST_PAIR_DIR"]) / (mode + ".passed")
        if result or not completed.exists():
            raise RuntimeError(f"Swift {mode} test did not pass")
    finally:
        if proc.returncode is None:
            proc.kill()
            await proc.wait()


async def check(binary, loopback, iphone, bundle, permission_cycle):
    with tempfile.TemporaryDirectory(prefix="connekt-usbmux-", dir="/tmp") as scratch:
        directory = Path(scratch)
        with socket.socket() as selector:
            selector.bind(("127.0.0.1", 0))
            phone_port = selector.getsockname()[1]
        app = "dev.connekt.test.swift." + uuid.uuid4().hex
        if iphone:
            app = "dev.connekt.test.ios-hardware"
            # Same product-specific usbmux port as both published SDK entry points.
            hashed = 2166136261
            for byte in app.encode():
                hashed = ((hashed ^ byte) * 16777619) & 0xffffffff
            phone_port = 20001 + (hashed % 4000) * 11
        run = str(uuid.uuid4())
        env = {**os.environ, "CONNEKT_TEST_PAIR_APP": app, "CONNEKT_TEST_PAIR_DIR": scratch,
               "CONNEKT_TEST_PAIR_USB_PORT": str(phone_port)}
        connections, device_ids = set(), set()
        def connect(reader, writer):
            if iphone:
                return relay_iphone(reader, writer, iphone, phone_port, directory / "unplug", connections, device_ids)
            return usbmux(reader, writer, directory / "unplug", phone_port)
        server = await asyncio.start_unix_server(connect, path=directory / "mux.sock")
        async with server:
            try:
                for mode in (["denied", "reopen"] if permission_cycle else ["enroll", "reopen"]):
                    hub = await asyncio.create_subprocess_exec(
                        str(binary), app, scratch, str(phone_port), "local" if loopback else "bonjour",
                        stdout=asyncio.subprocess.PIPE)
                    try:
                        port = int(await asyncio.wait_for(hub.stdout.readline(), 90))
                        print(f"Checking {mode}, paired Hub port {port}", flush=True)
                        if iphone:
                            await physical_client(iphone, bundle, directory, run, mode, connections)
                            if mode == "denied":
                                (directory / "unplug").touch()
                                for stream in list(connections):
                                    stream.close()
                                await asyncio.to_thread(input, "USB echo passed with wireless blocked. Enable Local Network for the Demo, then press Enter: ")
                        else:
                            await run_client(env, mode, port if loopback else 0)
                    finally:
                        if hub.returncode is None:
                            hub.send_signal(signal.SIGINT)
                            try:
                                await asyncio.wait_for(hub.wait(), 5)
                            except asyncio.TimeoutError:
                                hub.kill()
                                await hub.wait()
            finally:
                if not iphone:
                    await run_client(env, "cleanup")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--loopback", action="store_true")
    modes.add_argument("--iphone", metavar="USB_UDID", help="use an attached iPhone with the current signed Debug Demo installed")
    parser.add_argument("--bundle-id", default="dev.mobra.connekt.demo", help="installed Debug Demo bundle id")
    parser.add_argument("--skip-build", action="store_true", help="use the previously built Hub fixture and Swift tests")
    parser.add_argument("--permission-cycle", action="store_true", help="start with Local Network off; prompts before recovery")
    args = parser.parse_args()
    if args.permission_cycle and not args.iphone:
        parser.error("--permission-cycle requires --iphone")
    manifest = str(ROOT / "server/Cargo.toml")
    if not args.skip_build:
        subprocess.run(["cargo", "build", "--locked", "--manifest-path", manifest, "-p", "connekt-paired-ios-fixture", "--bin", EXAMPLE], check=True)
        if not args.iphone:
            subprocess.run(["swift", "build", "--build-tests", "--package-path", str(ROOT / "clients/ios")], check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "server/target"))
    asyncio.run(check(target / "debug" / EXAMPLE, args.loopback, args.iphone, args.bundle_id, args.permission_cycle))
