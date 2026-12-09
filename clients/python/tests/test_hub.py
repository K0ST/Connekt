"""Public Hub lifetime, client selection and events."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

from connekt_hub import (
    AdvancedOptions,
    AndroidUsbConfig,
    ConnektError,
    ConnektHub,
    PairingConfig,
    PathInput,
    Payload,
    Subscription,
    UsbAccessoryIdentity,
)
from connekt_hub import _process
from connekt_hub._control import ControlConnection, PeerInfo
from connekt_hub._process import ManagedDaemon


def peer(name, online=True):
    return PeerInfo.from_dict({
        "peer_id": f"{name}/app",
        "device_id": name,
        "package_name": "app",
        "transports": ["lan"] if online else [],
    })


class HubTest(unittest.TestCase):
    def test_import_is_idle_and_exports_no_process_or_control_objects(self):
        code = """
from unittest.mock import patch
with patch("subprocess.Popen", side_effect=AssertionError("unexpected process")):
    import connekt_hub as sdk
    assert sdk.ConnektHub
    for module in (sdk, sdk.hub):
        for name in ("spawn_daemon", "ManagedDaemon", "ConnektClient", "ControlConnection", "PeerInfo"):
            assert not hasattr(module, name), name
"""
        subprocess.run([sys.executable, "-B", "-c", code], check=True)

    def test_missing_executable_explains_how_to_reinstall(self):
        with tempfile.TemporaryDirectory() as td, \
                mock.patch("connekt_hub.hub.__file__", str(Path(td) / "hub.py")), \
                mock.patch("subprocess.Popen") as popen:
            with self.assertRaisesRegex(ConnektError, "pip install.*connekt-hub") as error:
                ConnektHub.create(transports=["lan"])
            self.assertEqual(error.exception.code, "HUB_NOT_FOUND")
            popen.assert_not_called()

    def test_bundled_executable_works_with_empty_path_and_closes_after_error(self):
        executable = Path(__file__).resolve().parents[3] / "server/target/debug/connekt-hub"
        with tempfile.TemporaryDirectory() as td, \
                mock.patch("connekt_hub.hub.__file__", str(Path(td) / "hub.py")), \
                mock.patch.dict(os.environ, {"PATH": ""}):
            (Path(td) / "bin").mkdir()
            (Path(td) / "bin/connekt-hub-headless").symlink_to(executable)
            with self.assertRaisesRegex(RuntimeError, "test failed"):
                with ConnektHub.create(transports=["lan"], app_id="test") as hub:
                    child = hub._runtime.process
                    self.assertFalse(hub._runtime.ready["adb_enabled"])
                    self.assertFalse(hub._runtime.ready["usbmux_enabled"])
                    self.assertTrue(hub.url.startswith("ws://127.0.0.1:"))
                    self.assertEqual(hub.lan_urls, [])
                    self.assertEqual(hub.health()["app_id"], "test")
                    self.assertIsNone(child.poll())
                    raise RuntimeError("test failed")
            self.assertIsNotNone(child.poll())
            hub.close()

    def make_hub(self, **options):
        control = ControlConnection()
        process = mock.Mock()
        process.poll.return_value = None
        runtime = ManagedDaemon({"lan_urls": ["ws://example.test/ws"]}, control, process)
        runtime.stop = mock.Mock()
        with mock.patch("connekt_hub.hub._bundled_binary", return_value=Path("/bundled")), \
                mock.patch("connekt_hub._process.spawn_daemon", return_value=runtime) as spawn:
            hub = ConnektHub.create(**options)
            self.addCleanup(hub.close)
        return hub, runtime, spawn

    def test_validation_errors_are_reported_before_starting_the_hub(self):
        with mock.patch("connekt_hub.hub._bundled_binary") as binary:
            for bad in ([], "usb", ["wifi"], ["usb", "usb"], ["lan", "lan"]):
                with self.subTest(transports=bad), self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                    ConnektHub.create(transports=bad)
            for kwargs in (
                {"transports": ["usb"], "pairing": PairingConfig()},
                {"transports": ["lan"], "pairing": PairingConfig(methods=["usb"])},
                {"pairing": {"mode": "off"}},
                {"pairing": {"methods": ["code", "code"]}},
                {"pairing": {"methods": ["magic"]}},
                {"pairing": {"dir": "  "}},
                {"transports": ["lan"], "android_usb": AndroidUsbConfig()},
                {"request_timeout_ms": 0},
                {"advanced": {"usbmux_port_range": (70000, 70001)}},
                {"advanced": {"unknown": True}},
            ):
                with self.subTest(kwargs=kwargs), self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                    ConnektHub.create(**kwargs)
            binary.assert_not_called()

    def test_lan_only_transports_reaches_the_real_hub(self):
        executable = Path(__file__).resolve().parents[3] / "server/target/debug/connekt-hub"
        with mock.patch("connekt_hub.hub._bundled_binary", return_value=executable), \
                ConnektHub.create(app_id="python-lan-test", transports=["lan"]) as hub:
            transports = hub.health()["transports"]
            self.assertFalse(transports["adb"]["enabled"])
            self.assertFalse(transports["usbmux"]["enabled"])
            self.assertTrue(transports["lan_ws"]["enabled"])
            self.assertTrue(hub.url.startswith("ws://127.0.0.1:"))

    def test_connection_updates_reach_existing_client_handles(self):
        paths = ["usb"]
        hub, runtime, spawn = self.make_hub(transports=paths)
        paths.append("lan")
        self.assertEqual(spawn.call_args.kwargs["transports"], ["usb"])
        self.assertEqual(spawn.call_args.kwargs["listen"], "127.0.0.1:0")
        runtime.ready["lan_ws_enabled"] = False
        with self.assertRaisesRegex(ConnektError, "transports"):
            _ = hub.url
        with self.assertRaisesRegex(ConnektError, "transports"):
            hub.wait_for_client(id="missing", timeout_ms=0)

        def change(active, reason, paths=None):
            conn = {"active": active, "standby": [], "blocked": ["lan"],
                    "status": "connected" if active else "recovering", "reason": reason}
            if paths is not None:
                conn["paths"] = paths
            runtime.client._emit_peers([PeerInfo.from_dict({
                "peer_id": "a/app", "transports": [active] if active else [],
                "connection": conn,
            })])

        change("adb", "connected", [{
            "transport": "adb", "group": "usb", "healthy": True,
            "rtt_ms": 2, "jitter_ms": 1, "tx_bytes_per_sec": 1200000,
            "rx_bytes_per_sec": 800000, "queued_bytes": 4096,
        }])
        client = hub.wait_for_client(timeout_ms=0)
        self.assertEqual(client.connection.blocked, ("lan",))
        self.assertEqual(len(client.connection.paths), 1)
        self.assertEqual(client.connection.paths[0].transport, "adb")
        self.assertEqual(client.connection.paths[0].rtt_ms, 2)
        self.assertEqual(client.connection.paths[0].tx_bytes_per_sec, 1200000)
        change(None, "all_links_lost")
        self.assertIsNone(client.connection.active)
        self.assertEqual(client.connection.status, "recovering")
        change("adb", "resumed")
        self.assertEqual(client.connection.reason, "resumed")
        hub.close()
        self.assertEqual(client.connection.status, "disconnected")
        self.assertEqual(client.connection.paths, ())

    def test_android_usb_is_separate_from_ios_and_lan(self):
        hub, runtime, spawn = self.make_hub(
            transports=["usb"],
            android_usb=AndroidUsbConfig(mode="aoa", accessory=UsbAccessoryIdentity(manufacturer="Acme", model="Tool")),
        )
        self.assertEqual(spawn.call_args.kwargs["android_usb"]["mode"], "aoa")
        self.assertEqual(spawn.call_args.kwargs["android_usb"]["accessory"]["manufacturer"], "Acme")
        with mock.patch.object(runtime.client, "list_android_usb_devices", return_value=[{"id": "selection"}]):
            self.assertEqual(hub.list_android_usb_devices(), [{"id": "selection"}])
        with mock.patch.object(runtime.client, "connect_android_usb", return_value="aoa") as connect:
            self.assertEqual(hub.connect_android_usb("selection"), "aoa")
            connect.assert_called_once_with("selection")
        with self.assertRaises(ConnektError):
            AndroidUsbConfig(mode="lan")
        for options in ({"model": ""}, {"description": "\u754c" * 86}):
            with self.assertRaises(ConnektError):
                UsbAccessoryIdentity(**options)
        with self.assertRaises(ConnektError):
            ConnektHub.create(transports=["lan"], android_usb=AndroidUsbConfig())

    def test_default_pairing_keeps_browser_and_control_local(self):
        hub, runtime, spawn = self.make_hub(request_timeout_ms=321)
        self.assertEqual(spawn.call_args.kwargs["listen"], "127.0.0.1:0")
        self.assertIsNone(spawn.call_args.kwargs["transports"])
        self.assertIsNone(spawn.call_args.kwargs["pairing_mode"])
        self.assertEqual(hub.lan_urls, ["ws://example.test/ws"])
        self.assertEqual(runtime.client.default_timeout_ms, 321)
        hub.close()
        hub.close()
        runtime.stop.assert_called_once()

    def test_remembered_clients_can_be_managed_while_offline(self):
        executable = Path(__file__).resolve().parents[3] / "server/target/debug/connekt-hub"
        with tempfile.TemporaryDirectory() as directory, \
                mock.patch("connekt_hub.hub._bundled_binary", return_value=executable), \
                ConnektHub.create(transports=["lan"], pairing=PairingConfig(dir=directory)) as hub:
            self.assertEqual(hub.list_paired_clients(), [])
            self.assertFalse(hub.forget_client("missing/example.app"))
            self.assertEqual(hub.lan_urls, [])

    def test_optional_pairing_opens_lan_listener_and_passes_advanced_options(self):
        _, _, spawn = self.make_hub(
            transports=["lan", "usb"],
            pairing=PairingConfig(mode="optional", dir="/tmp/connekt-dir"),
            advanced=AdvancedOptions(adb_reverse_port=21000, enable_bonjour=False),
        )
        opts = spawn.call_args.kwargs
        self.assertEqual(opts["listen"], "0.0.0.0:0")
        self.assertEqual(opts["transports"], ["lan", "usb"])
        self.assertEqual(opts["pairing_mode"], "optional")
        self.assertEqual(opts["pairing_dir"], "/tmp/connekt-dir")
        self.assertEqual(opts["adb_reverse_port"], 21000)
        self.assertFalse(opts["enable_bonjour"])

    def test_clients_ignore_offline_entries_and_support_filters_and_cancellation(self):
        hub, runtime, _ = self.make_hub()
        connected, disconnected = [], []
        subscription = hub.on_client_connected(lambda c: connected.append(c.id))
        hub.on_client_disconnected(lambda c: disconnected.append(c.id))
        update = runtime.client._emit_peers
        update([peer("a"), peer("b", False)])
        self.assertEqual(hub.wait_for_client(timeout_ms=0).id, "a/app")
        update([peer("a"), peer("b")])
        self.assertEqual(connected, ["a/app", "b/app"])
        with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
            hub.wait_for_client(package_name="app")
        self.assertEqual(hub.wait_for_client(device_id="b").id, "b/app")
        self.assertEqual(hub.wait_for_client(id="a/app").device_id, "a")
        with self.assertRaisesRegex(ConnektError, "TIMEOUT"):
            hub.wait_for_client(id="missing", timeout_ms=10)
        subscription.cancel()
        update([peer("a", False), peer("b"), peer("c")])
        self.assertEqual(len(hub.clients), 2)
        self.assertEqual(connected, ["a/app", "b/app"])
        self.assertEqual(disconnected, ["a/app"])

    def test_wait_wakes_for_connection_or_close(self):
        for closing in (True, False):
            hub, runtime, _ = self.make_hub()
            results = []
            waiting = threading.Event()

            def wait():
                try:
                    results.append(hub.wait_for_client(timeout_ms=3000).id)
                except ConnektError as exc:
                    results.append(exc.code)

            runtime.process.poll.side_effect = lambda: waiting.set()
            thread = threading.Thread(target=wait)
            thread.start()
            self.assertTrue(waiting.wait(timeout=1))
            if closing:
                hub.close()
            else:
                runtime.client._emit_peers([peer("a")])
            thread.join(timeout=1)
            self.assertEqual(results, ["HUB_CLOSED" if closing else "a/app"])

    def test_wireless_pairing_code_and_approval_with_real_hub(self):
        import tempfile
        executable = Path(__file__).resolve().parents[3] / "server/target/debug/connekt-hub"
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch("connekt_hub.hub._bundled_binary", return_value=executable), \
                    ConnektHub.create(
                        app_id="python-wireless-test",
                        transports=["lan"],
                        pairing=PairingConfig(methods=["code", "approval"], dir=tmp),
                    ) as hub:
                pair = hub.create_pairing_code(ttl_ms=30_000, max_uses=2)
                self.assertEqual(len(pair.code), 6)
                self.assertTrue(pair.code.isdigit())
                self.assertTrue(pair.qr_payload.startswith("connekt://pair?v=1&h="))
                self.assertEqual(pair.max_uses, 2)
                self.assertTrue(pair.cancel())
                self.assertFalse(pair.cancel())
                sub = hub.on_pairing_request(lambda _req: None)
                sub.cancel()

            with mock.patch("connekt_hub.hub._bundled_binary", return_value=executable), \
                    ConnektHub.create(
                        app_id="python-usb-only-methods",
                        pairing=PairingConfig(methods=["usb"], dir=str(Path(tmp) / "usb-only")),
                    ) as usb_hub:
                with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                    usb_hub.create_pairing_code()
                with self.assertRaisesRegex(ConnektError, "INVALID_REQUEST"):
                    usb_hub.on_pairing_request(lambda _req: None)

    def test_startup_timeout_ms_alias_and_conflict_validation(self):
        _, _, spawn_ms = self.make_hub(advanced=AdvancedOptions(startup_timeout_ms=2500))
        self.assertAlmostEqual(spawn_ms.call_args.kwargs["startup_timeout"], 2.5)

        _, _, spawn_dict = self.make_hub(advanced={"startup_timeout_ms": 1500})
        self.assertAlmostEqual(spawn_dict.call_args.kwargs["startup_timeout"], 1.5)

        _, _, spawn_sec = self.make_hub(advanced=AdvancedOptions(startup_timeout=3.5))
        self.assertAlmostEqual(spawn_sec.call_args.kwargs["startup_timeout"], 3.5)

        # Matching values in both fields are accepted cleanly.
        _, _, spawn_both = self.make_hub(advanced=AdvancedOptions(startup_timeout=2.5, startup_timeout_ms=2500))
        self.assertAlmostEqual(spawn_both.call_args.kwargs["startup_timeout"], 2.5)

        # Conflicting or invalid timeout values raise ValueError.
        with self.assertRaises(ValueError):
            AdvancedOptions(startup_timeout=2.0, startup_timeout_ms=3000)
        for bad in (
            {"startup_timeout_ms": 0},
            {"startup_timeout_ms": -100},
            {"startup_timeout_ms": True},
            {"startup_timeout": 0.0},
            {"startup_timeout": -1.0},
            {"startup_timeout": float("nan")},
            {"startup_timeout": True},
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                AdvancedOptions(**bad)

    def test_lan_urls_and_paired_lan_urls_defensive_and_pathlike_options(self):
        # Missing or None lan_urls / paired_lan_urls return [] cleanly without KeyError.
        for ready in ({}, {"lan_urls": None, "paired_lan_urls": None}):
            control = ControlConnection()
            process = mock.Mock()
            process.poll.return_value = None
            runtime = ManagedDaemon(ready, control, process)
            runtime.stop = mock.Mock()
            hub = ConnektHub(runtime)
            self.addCleanup(hub.close)
            self.assertEqual(hub.lan_urls, [])
            self.assertEqual(hub.paired_lan_urls, [])

        # Populated paired_lan_urls returns a defensive copy.
        control = ControlConnection()
        process = mock.Mock()
        process.poll.return_value = None
        runtime = ManagedDaemon(
            {"lan_urls": ["ws://192.168.1.5:9527/ws"], "paired_lan_urls": ["wss://192.168.1.5:9528/ws"]},
            control,
            process,
        )
        runtime.stop = mock.Mock()
        hub = ConnektHub(runtime)
        self.addCleanup(hub.close)
        paired = hub.paired_lan_urls
        self.assertEqual(paired, ["wss://192.168.1.5:9528/ws"])
        paired.append("wss://mutated.invalid/ws")
        self.assertEqual(hub.paired_lan_urls, ["wss://192.168.1.5:9528/ws"])

        # PairingConfig.dir and AdvancedOptions.binary_path accept PathLike inputs.
        self.assertIsNotNone(PathInput)
        _, _, spawn = self.make_hub(
            pairing=PairingConfig(dir=Path("/tmp/connekt-pathlike")),
            advanced=AdvancedOptions(binary_path=Path("/tmp/connekt-hub-bin")),
        )
        self.assertEqual(spawn.call_args.kwargs["pairing_dir"], "/tmp/connekt-pathlike")
        self.assertEqual(spawn.call_args.kwargs["binary_path"], "/tmp/connekt-hub-bin")

    def test_payload_json_empty_and_subscription_context_manager(self):
        # Payload.json(value) classmethod + payload.json() instance method coexist cleanly.
        p = Payload.json({"ok": True, "count": 3, "items": ["a", "b"]})
        self.assertIsInstance(p, Payload)
        self.assertEqual(p.encoding, "utf8")
        self.assertEqual(p.json(), {"ok": True, "count": 3, "items": ["a", "b"]})
        self.assertEqual(Payload.json(None).json(), None)
        self.assertEqual(Payload.of('{"k":"v"}').json(), {"k": "v"})

        # Payload.EMPTY is clean and immutable.
        self.assertEqual(Payload.EMPTY.bytes, b"")
        self.assertEqual(Payload.EMPTY.text, "")
        self.assertEqual(len(Payload.EMPTY), 0)
        self.assertEqual(Payload.EMPTY.encoding, "utf8")
        with self.assertRaises(AttributeError):
            Payload.EMPTY.encoding = "base64"  # type: ignore[misc]

        # Subscription supports `with` blocks and calls cancel() once on exit.
        cancelled = []
        with Subscription(lambda: cancelled.append(1)) as sub:
            self.assertIsInstance(sub, Subscription)
            self.assertEqual(cancelled, [])
        self.assertEqual(cancelled, [1])

        cancelled_exc = []
        with self.assertRaises(RuntimeError):
            with Subscription(lambda: cancelled_exc.append(1)):
                raise RuntimeError("boom")
        self.assertEqual(cancelled_exc, [1])

        # Manual cancel inside `with` remains idempotent on exit.
        cancelled_once = []
        with Subscription(lambda: cancelled_once.append(1)) as sub:
            sub.cancel()
        self.assertEqual(cancelled_once, [1])

        # Works directly with Hub subscriptions too.
        hub, runtime, _ = self.make_hub()
        seen = []
        with hub.on_client_connected(lambda c: seen.append(c.id)):
            runtime.client._emit_peers([peer("a")])
        runtime.client._emit_peers([peer("a"), peer("b")])
        self.assertEqual(seen, ["a/app"])
