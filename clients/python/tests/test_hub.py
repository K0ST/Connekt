"""Public Hub lifetime, client selection and events."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

from connekt_hub import ConnektError, ConnektHub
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
                ConnektHub.create(usb=False)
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
                with ConnektHub.create(usb=False, app_id="test") as hub:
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

    def test_wifi_is_opt_in_and_usb_is_on_by_default(self):
        hub, runtime, spawn = self.make_hub(wifi=True, default_timeout_ms=321)
        self.assertEqual(spawn.call_args.kwargs["listen"], "0.0.0.0:0")
        self.assertFalse(spawn.call_args.kwargs["no_adb"])
        self.assertFalse(spawn.call_args.kwargs["no_usbmux"])
        self.assertEqual(hub.lan_urls, ["ws://example.test/ws"])
        self.assertEqual(runtime.client.default_timeout_ms, 321)
        hub.close()
        hub.close()
        runtime.stop.assert_called_once()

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
