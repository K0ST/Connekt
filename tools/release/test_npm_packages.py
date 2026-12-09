"""Exercise release ordering without contacting npm or uploading anything."""

import json
from pathlib import Path
from subprocess import CalledProcessError, CompletedProcess
import tempfile
import unittest
from unittest.mock import patch

import npm_packages as npm


class NpmReleaseTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = Path(tmp.name).resolve()
        self.hubs = [f"@connekt/hub-{key}" for key in npm.TARGETS]
        self.names = self.hubs + ["@connekt/hub", "@connekt/client"]
        self.registry = {}
        self.events = []
        self.reject_upload = None
        self.corrupt_upload = None
        self.visibility_delay = {}
        for name in self.names:
            npm.tarball(self.out, name).write_bytes(name.encode())

    def run_npm(self, args, **kwargs):
        if args[:2] == ["npm", "view"]:
            name, version = args[2].rsplit("@", 1)
            self.assertEqual(version, npm.VERSION)
            self.events.append(("view", name))
            if name in self.registry:
                if not self.visibility_delay.get(name):
                    return CompletedProcess(args, 0, json.dumps(self.registry[name]))
                self.visibility_delay[name] -= 1
            return CompletedProcess(args, 1, '{"error":{"code":"E404"}}')
        self.assertEqual(args[:2], ["npm", "publish"])
        self.assertTrue(kwargs["check"])
        name = next(n for n in self.names if npm.tarball(self.out, n) == args[2])
        self.events.append(("publish", name))
        if name == self.reject_upload:
            raise CalledProcessError(1, args, stderr="E403")
        self.registry[name] = "sha512-mismatch" if name == self.corrupt_upload else npm.integrity(args[2])
        return CompletedProcess(args, 0)

    def run_cli(self, command):
        with patch("subprocess.run", self.run_npm), patch("time.sleep"):
            npm.main([command, str(self.out)])

    def test_pins(self):
        npm.check_versions()

    def test_preflight_only_reads_and_publish_rechecks_for_conflicts(self):
        with patch("builtins.print"):
            self.run_cli("preflight")
        self.assertEqual(self.events, [("view", name) for name in self.names])
        self.assertEqual(self.registry, {})
        self.events.clear()
        self.registry["@connekt/client"] = "sha512-previous-client"
        for command in ("publish", "preflight"):
            with self.subTest(command=command), self.assertRaisesRegex(ValueError, "@connekt/client@"):
                self.run_cli(command)
            self.assertEqual(self.events, [("view", name) for name in self.names])
            self.events.clear()

    def test_check_all_then_publish_and_confirm_only_missing_packages(self):
        first = self.hubs[0]
        self.registry[first] = npm.integrity(npm.tarball(self.out, first))
        self.run_cli("publish")
        expected = [("view", name) for name in self.names]
        for name in self.names[1:]:
            expected.extend([("publish", name), ("view", name)])
        self.assertEqual(self.events, expected)
        self.events.clear()
        self.run_cli("publish")
        self.assertEqual(self.events, [("view", name) for name in self.names])

    def test_failed_upload_stops_and_retry_resumes_at_first_missing_package(self):
        self.reject_upload = self.hubs[2]
        with self.assertRaises(CalledProcessError):
            self.run_cli("publish")
        self.assertEqual([name for action, name in self.events if action == "publish"], self.hubs[:3])
        self.assertEqual(list(self.registry), self.hubs[:2])

        self.events.clear()
        self.reject_upload = None
        self.run_cli("publish")
        self.assertEqual(self.events[:6], [("view", name) for name in self.names])
        self.assertEqual([name for action, name in self.events if action == "publish"], self.names[2:])
        self.assertEqual(list(self.registry), self.names)

    def test_wait_for_hub_before_publishing_client(self):
        self.visibility_delay["@connekt/hub"] = 2
        self.run_cli("publish")
        self.assertEqual(self.events[-6:], [
            ("publish", "@connekt/hub"),
            ("view", "@connekt/hub"),
            ("view", "@connekt/hub"),
            ("view", "@connekt/hub"),
            ("publish", "@connekt/client"),
            ("view", "@connekt/client"),
        ])

    def test_slow_new_package_is_uploaded_once_and_confirmed_before_the_next(self):
        first = self.hubs[0]
        # The first package takes five minutes to appear on the public registry.
        self.visibility_delay[first] = 12
        with patch("subprocess.run", self.run_npm), patch("time.sleep") as sleep, patch("builtins.print"):
            npm.publish(self.out)
        self.assertGreaterEqual(sum(c.args[0] for c in sleep.call_args_list), 300)
        self.assertEqual(self.events.count(("publish", first)), 1)
        start = self.events.index(("publish", first))
        end = self.events.index(("publish", self.hubs[1]))
        self.assertEqual(self.events[start + 1:end], [("view", first)] * 13)

    def test_wrong_integrity_after_upload_blocks_client(self):
        self.corrupt_upload = "@connekt/hub"
        with self.assertRaisesRegex(ValueError, "different contents"):
            self.run_cli("publish")
        self.assertEqual(self.events[-2:], [("publish", "@connekt/hub"), ("view", "@connekt/hub")])
        self.assertNotIn("@connekt/client", self.registry)

    def test_unavailable_package_blocks_the_rest_of_the_release(self):
        for name in (self.hubs[0], "@connekt/hub", "@connekt/client"):
            with self.subTest(package=name):
                self.events.clear()
                self.registry.clear()
                attempts = len(npm.VISIBILITY_DELAYS) + 1
                self.visibility_delay = {name: attempts}
                with patch("builtins.print"), self.assertRaisesRegex(RuntimeError, "still unavailable"):
                    self.run_cli("publish")
                self.assertEqual(list(self.registry), self.names[:self.names.index(name) + 1])
                self.assertEqual(self.events[-attempts:], [("view", name)] * attempts)

    def test_registry_error_is_not_a_missing_package(self):
        denied = CompletedProcess([], 1, '{"error":{"code":"E403"}}', "forbidden")
        with patch("subprocess.run", return_value=denied) as run, self.assertRaisesRegex(RuntimeError, "forbidden"):
            npm.publish(self.out)
        self.assertEqual(run.call_count, 1)


if __name__ == "__main__":
    unittest.main()
