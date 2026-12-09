"""Offline checks for the actual Actions dependency graph and read-only release plan."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from urllib.error import HTTPError

import release_preflight as release


class PreflightTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.wheels = Path(tmp.name)
        self.files = []
        for target in release.TARGETS:
            path = self.wheels / f"connekt_hub-{release.VERSION}-{target}.whl"
            path.write_bytes(target.encode())
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            self.files.append({"filename": path.name, "digests": {"sha256": digest}})
        self.env = dict(GITHUB_REPOSITORY="owner/repo", GH_TOKEN="read-only",
                        ENABLE_NPM_PUBLISH="true", NPM_READY="true",
                        ENABLE_MAVEN_CENTRAL="true", MAVEN_READY="true",
                        ENABLE_CRATES_PUBLISH="true", CARGO_READY="true",
                        ENABLE_PYPI_PUBLISH="true")
        mock = patch.object(release, "fetch", return_value=None)
        self.fetch = mock.start()
        self.addCleanup(mock.stop)

    def plan(self, **overrides):
        return release.plan(self.wheels, {**self.env, **overrides})

    def test_new_release_checks_all_enabled_destinations(self):
        self.assertEqual(self.plan(), dict(sdk=True, noop=True, crate=True, pypi=True))
        self.assertEqual(self.fetch.call_count, 5)
        self.assertEqual(self.fetch.call_args_list[0].kwargs, {"token": "read-only"})
        self.assertTrue(all(not call.kwargs for call in self.fetch.call_args_list[1:]))

    def test_no_npm_or_missing_required_credentials_stops_before_upload(self):
        for setting in ("ENABLE_NPM_PUBLISH", "NPM_READY", "MAVEN_READY", "CARGO_READY"):
            with self.subTest(setting=setting), self.assertRaises(ValueError):
                self.plan(**{setting: "false"})

    def test_disabled_registries_require_no_credentials_or_lookups(self):
        plan = self.plan(ENABLE_MAVEN_CENTRAL="", ENABLE_CRATES_PUBLISH="", ENABLE_PYPI_PUBLISH="")
        self.assertFalse(any(plan.values()))
        self.assertEqual(self.fetch.call_count, 1)  # GitHub Release

    def test_flags_match_actions_and_reject_typos(self):
        self.assertTrue(all(self.plan(ENABLE_NPM_PUBLISH="True", ENABLE_PYPI_PUBLISH="TRUE").values()))
        with self.assertRaisesRegex(ValueError, "ENABLE_CRATES_PUBLISH"):
            self.plan(ENABLE_CRATES_PUBLISH="tru")

    def test_no_implicit_github_overwrite(self):
        self.fetch.return_value = b"{}"
        with self.assertRaisesRegex(ValueError, "GitHub Release"):
            self.plan()
        self.assertFalse(any(self.plan(ALLOW_OVERWRITE="true", ENABLE_PYPI_PUBLISH="false").values()))

    def test_retry_only_requests_missing_artifacts(self):
        self.fetch.side_effect = [None, b"pom", None, b"crate", json.dumps({"urls": self.files})]
        self.assertEqual(self.plan(), dict(sdk=False, noop=True, crate=False, pypi=False))

    def test_existing_python_wheels_must_match(self):
        self.fetch.return_value = json.dumps({"urls": self.files[:2]})
        self.assertTrue(release.check_pypi(self.wheels))
        (self.wheels / self.files[0]["filename"]).write_bytes(b"different")
        with self.assertRaisesRegex(ValueError, "Different contents"):
            release.check_pypi(self.wheels)


class HttpTest(unittest.TestCase):
    @patch.object(release, "urlopen")
    def test_only_404_means_missing(self, get):
        url = "https://registry.invalid/package"
        for status in (404, 401, 403, 429, 500, 503):
            get.side_effect = HTTPError(url, status, "mock", None, None)
            if status == 404:
                self.assertIsNone(release.fetch(url))
            else:
                with self.subTest(status=status), self.assertRaises(HTTPError):
                    release.fetch(url)
            self.assertEqual(get.call_args.args[0].get_method(), "GET")


class WorkflowTest(unittest.TestCase):
    @staticmethod
    def read_jobs(filename):
        path = Path(__file__).resolve().parents[2] / ".github/workflows" / filename
        try:
            import yaml
        except ImportError:
            # Stock macOS ships Ruby's YAML parser without PyYAML.
            if not shutil.which("ruby") and not os.environ.get("CI"):
                raise unittest.SkipTest("Install PyYAML or Ruby to check the Actions workflow")
            script = 'puts JSON.generate(YAML.safe_load(File.read(ARGV[0]))["jobs"])'
            return json.loads(subprocess.check_output(["ruby", "-ryaml", "-rjson", "-e", script, path]))
        else:
            return yaml.safe_load(path.read_text())["jobs"]

    @classmethod
    def setUpClass(cls):
        cls.jobs = cls.read_jobs("release.yml")
        cls.pages = cls.read_jobs("docs.yml")

    def test_all_checks_are_mandatory_before_npm(self):
        checks = {"verify", "verify-swift", "build-hub-binaries", "build-android-demo"}
        packages = self.jobs["verify-packages"]
        self.assertEqual(set(packages["needs"]), checks)
        npm = self.jobs["publish-npm"]
        self.assertIn("verify-packages", npm["needs"])
        self.assertEqual(npm["if"], "needs.verify.outputs.should_publish == 'true' && vars.ENABLE_NPM_PUBLISH == 'true'")
        for name in checks | {"verify-packages", "publish-npm"}:
            job = self.jobs[name]
            self.assertNotIn("continue-on-error", job)
            for step in job["steps"]:
                self.assertNotIn("continue-on-error", step)
                if step.get("id") not in ("plan", "release_site"):
                    self.assertNotIn("if", step)
        steps = "\n".join(s.get("run", "") for s in packages["steps"])
        for command in ("verify-npm.py", "--type-tools", "build-python.py", "verify-python.py", "release_preflight.py",
                        "npm_packages.py preflight"):
            self.assertIn(command, steps)
        self.assertIn("npm_packages.py publish", npm["steps"][-1]["run"])

    def test_packaged_sdks_are_checked_before_publish(self):
        for job, script in [("verify", "verify-rust.sh"), ("build-android-demo", "verify-android.sh")]:
            commands = [step.get("run", "") for step in self.jobs[job]["steps"]]
            self.assertTrue(any(f"bash tools/release/{script}" in command for command in commands), job)

    def test_documentation_waits_for_the_matching_release(self):
        verify = self.jobs["verify"]["steps"]
        github = self.jobs["github-release"]
        for registry in ("publish-pypi", "publish-maven-central", "publish-crates"):
            self.assertIn(registry, github["needs"])
        self.assertIn("!failure()", github["if"])
        self.assertIn("!cancelled()", github["if"])
        stage = next(step for step in verify if step.get("id") == "release_site")
        self.assertIn("steps.ver.outputs.should_publish == 'true'", stage["if"])
        self.assertTrue(any("make docs-build RELEASE=1" in s.get("run", "") for s in verify))
        build = self.pages["build"]
        self.assertIn("github.event.workflow_run.conclusion == 'success'", build["if"])
        self.assertIn("github.ref == 'refs/heads/main'", build["if"])
        self.assertEqual(self.pages["deploy"]["if"], "needs.build.outputs.ready == 'true'")
        step = next(s for s in build["steps"] if s.get("id") == "site")
        # Exercise the actual decision in docs.yml. Only the mock and local text tools are on PATH.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "VERSION").write_text(release.VERSION)
            for command in ("cat", "grep"):
                (root / command).symlink_to(shutil.which(command))
            gh = root / "gh"
            gh.write_text("""#!/bin/bash
case "$1 $2" in
  "release view") echo "$LATEST" ;;
  "api repos/owner/repo/actions/runs/42/artifacts") echo "$ARTIFACT" ;;
  *) exit 2 ;;
esac
""")
            gh.chmod(0o700)
            tag = f"v{release.VERSION}"
            artifact = f"site-{tag}"
            output = root / "output"
            for latest, run, name, expected in [
                ("v0.0.0", "", "", []),                    # main before release
                (tag, "42", "npm-packages", []),            # verification only
                (tag, "42", "site-v0.0.0", []),             # wrong version
                (tag, "42", artifact, [f"artifact={artifact}", "ready=true"]),
                (tag, "", "", ["ready=true"]),               # docs update after release
            ]:
                with self.subTest(latest=latest, run=run, name=name):
                    output.write_text("")
                    env = dict(PATH=tmp, GITHUB_OUTPUT=str(output), GITHUB_REPOSITORY="owner/repo",
                               LATEST=latest, RUN_ID=run, ARTIFACT=name)
                    subprocess.run(["/bin/bash", "-c", step["run"]], cwd=root, env=env,
                                   check=True, capture_output=True)
                    self.assertEqual(output.read_text().splitlines(), expected)

    def test_release_checks_the_actual_demos(self):
        swift = self.jobs["verify-swift"]["steps"]
        commands = "\n".join(s.get("run", "") for s in swift)
        self.assertIn("make ios-sim", commands)
        self.assertIn("make check-browser", commands)
        android = self.jobs["build-android-demo"]["steps"]
        commands = "\n".join(s.get("run", "") for s in android)
        for task in ("assembleAppADebug", "assembleAppBDebug"):
            self.assertIn(task, commands)

    def test_only_npm_success_unlocks_other_publications(self):
        for name in ("publish-maven-central", "publish-pypi", "publish-crates", "github-release"):
            job = self.jobs[name]
            self.assertIn("publish-npm", job["needs"])
            self.assertEqual(job["if"].split("&&", 1)[0].strip(), "needs.publish-npm.result == 'success'")
            self.assertNotIn("always()", job["if"])

    def test_publishers_download_only_their_verified_files(self):
        packages = self.jobs["verify-packages"]["steps"]
        uploaded = {s["with"]["name"] for s in packages if s.get("uses", "").startswith("actions/upload-artifact@")}
        for name, artifact in (("publish-npm", "npm-packages"), ("publish-pypi", "python-wheels"),
                               ("github-release", "github-assets")):
            self.assertIn(artifact, uploaded)
            downloads = [s["with"]["name"] for s in self.jobs[name]["steps"]
                         if s.get("uses", "").startswith("actions/download-artifact@")]
            self.assertEqual(downloads, [artifact])


if __name__ == "__main__":
    unittest.main()
