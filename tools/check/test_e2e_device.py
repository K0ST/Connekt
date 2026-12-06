"""Offline discovery tests. No USB device or running Hub is needed."""

import importlib.util
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import call, patch


spec = importlib.util.spec_from_file_location("e2e_device", Path(__file__).with_name("e2e-device.py"))
device = importlib.util.module_from_spec(spec)
spec.loader.exec_module(device)
A, B = device.APP_A_PKG, device.APP_B_PKG


def peer(package, transports=("adb",), serial="phone"):
    return SimpleNamespace(package_name=package, serial=serial, transports=transports, active_transport="adb")


class DiscoveryTests(unittest.TestCase):
    def discover(self, snapshot, launched=(), primary=None):
        elapsed = 0

        def sleep(seconds):
            nonlocal elapsed
            elapsed += seconds

        client = SimpleNamespace(refresh_peers=lambda: snapshot(elapsed))
        with patch.object(device, "time", SimpleNamespace(monotonic=lambda: elapsed, sleep=sleep)):
            peers = device.wait_for_demo_peers(client, "phone", 5, launched, primary)
        return [p.package_name for p in peers], elapsed

    def test_waits_for_requested_app_even_after_another_app_arrives(self):
        actual = self.discover(lambda t: [peer(B)] if t < 4 else [peer(B), peer(A)], primary=A)
        self.assertEqual(actual, ([B, A], 4))

    def test_both_launched_apps_get_the_full_deadline(self):
        actual = self.discover(lambda t: [peer(A)] if t < 5 else [peer(A), peer(B)], {A, B}, A)
        self.assertEqual(actual, ([A, B], 5))

    def test_never_combines_old_snapshots_or_counts_suspended_and_wifi_links(self):
        stale = [peer(A, ()), peer(A, ("lan",)), peer(A, serial="other"), peer(B)]
        actual = self.discover(lambda t: [peer(A)] if t < 1 else stale, {A, B}, A)
        self.assertEqual(actual, ([B], 5))
        self.assertEqual(self.discover(lambda t: [peer(A)] if t < 1 else []), ([], 5))

    def test_one_launched_demo_is_enough_when_the_other_fails_to_start(self):
        installed = SimpleNamespace(returncode=0, stdout="package:/app/base.apk", stderr="")
        failed = SimpleNamespace(returncode=0, stdout="", stderr="Error type 3")
        running = SimpleNamespace(returncode=0, stdout="Warning: Activity not started, intent delivered", stderr="")
        with patch.object(device, "run_adb", side_effect=[installed, failed, installed, running]), \
                patch.object(device.time, "sleep"), patch("builtins.print"):
            launched = device.maybe_install_and_launch("phone", install=False, launch=True, primary_app="a")
        self.assertEqual(launched, {A})
        self.assertEqual(self.discover(lambda t: [peer(A)], launched, A), ([A], 0))

    def test_first_app_connects_in_foreground_before_switching_even_if_another_app_is_already_online(self):
        events = []

        def run(args, **kwargs):
            if "path" in args:
                return SimpleNamespace(returncode=0, stdout="package:/app/base.apk")
            events.append(args[-1].split("/")[0])
            return SimpleNamespace(returncode=0, stdout="Status: ok", stderr="")

        snapshots = iter([[peer(A)], [peer(A), peer(B)]])

        def refresh():
            events.append("poll")
            return next(snapshots)

        with patch.object(device, "run_adb", side_effect=run), patch.object(device.time, "sleep"), patch("builtins.print"):
            launched = device.maybe_install_and_launch(
                "phone", False, True, "a", client=SimpleNamespace(refresh_peers=refresh)
            )
        self.assertEqual(launched, {A, B})
        self.assertEqual(events, [B, "poll", "poll", A])

    def test_release_run_does_not_silently_skip_cross_app_relay(self):
        with patch.object(device, "list_adb_devices", return_value=["phone"]), \
                patch.object(device, "spawn_daemon"), \
                patch.object(device, "maybe_install_and_launch", return_value={A}), \
                patch("sys.argv", ["e2e-device.py", "--daemon-bin", __file__, "--launch", "--require-both"]), \
                patch("builtins.print"):
            self.assertEqual(device.main(), 1)


class TimeoutDiagnosticsTests(unittest.TestCase):
    def test_only_the_freezer_controller_can_confirm_a_paused_app(self):
        pid = SimpleNamespace(returncode=0, stdout="7557\n", stderr="")
        for row, paused in (("6:freezer:/frozen", True), ("6:freezer:/", False), ("0::/frozen", False)):
            status = SimpleNamespace(returncode=0, stdout=f"3:cpu:/background\n{row}\n")
            with self.subTest(row=row), patch.object(device, "run_adb", side_effect=[pid, status]) as adb:
                message = device.diagnose_demo_process("phone", A)
                self.assertEqual("Android paused" in message, paused)
                self.assertEqual("--launch --primary-app a" in message, paused)
                self.assertEqual(adb.call_args_list, [
                    call(["shell", "pidof", A], serial="phone", check=False, timeout=1),
                    call(["shell", "run-as", A, "cat", "/proc/7557/cgroup"], serial="phone", check=False, timeout=1),
                ])

    def test_absent_process_is_distinct_from_unavailable_diagnostics(self):
        absent = SimpleNamespace(returncode=1, stdout="", stderr="")
        denied = SimpleNamespace(returncode=1, stdout="", stderr="permission denied")
        pid = SimpleNamespace(returncode=0, stdout="7557", stderr="")
        with patch.object(device, "run_adb", return_value=absent) as adb:
            self.assertIn("not running", device.diagnose_demo_process("phone", B))
            self.assertEqual(adb.call_count, 1)
        for results in ([denied], [pid, denied], [pid, SystemExit("timeout")], [OSError("offline")]):
            with self.subTest(results=results), patch.object(device, "run_adb", side_effect=results):
                self.assertIn("Could not check", device.diagnose_demo_process("phone", B))

    def test_timeout_diagnoses_only_missing_targets_once(self):
        argv = ["e2e-device.py", "--launch", "--primary-app", "a", "--daemon-bin", __file__]
        with patch.object(device.sys, "argv", argv), \
                patch.object(device, "list_adb_devices", return_value=["phone"]), \
                patch.object(device, "maybe_install_and_launch", return_value={A, B}), \
                patch.object(device, "spawn_daemon"), \
                patch.object(device, "wait_for_demo_peers", return_value=[peer(B)]), \
                patch.object(device, "diagnose_demo_process") as diagnose, patch("builtins.print"):
            self.assertEqual(device.main(), 1)
            diagnose.assert_called_once_with("phone", A)


if __name__ == "__main__":
    unittest.main()
