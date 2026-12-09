#!/usr/bin/env python3
"""Pack, check and publish the Connekt npm packages."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import time
import zipfile

ROOT = Path(__file__).resolve().parents[2]
CLIENT = ROOT / "clients/js"
HUB = CLIENT / "hub"
VERSION = (ROOT / "VERSION").read_text().strip()
# npm can accept a new package several minutes before it becomes readable.
# Poll the registry for up to 15 minutes of delays, never repeat the upload.
VISIBILITY_DELAYS = (5, 10, 15) + (30,) * 29
TARGETS = {
    "darwin-arm64": "aarch64-apple-darwin",
    "darwin-x64": "x86_64-apple-darwin",
    "linux-x64": "x86_64-unknown-linux-gnu",
    "win32-x64": "x86_64-pc-windows-msvc",
}


def check_versions():
    client = json.loads((CLIENT / "package.json").read_text())
    if client["name"] != "@connekt/client" or client["version"] != VERSION or client.get("optionalDependencies") or client.get("dependencies"):
        raise ValueError(f"Expected a standalone @connekt/client at {VERSION}")
    pkg = json.loads((HUB / "package.json").read_text())
    expected = {f"@connekt/hub-{key}": VERSION for key in TARGETS}
    if pkg["name"] != "@connekt/hub" or pkg["version"] != VERSION or pkg.get("optionalDependencies") != expected:
        raise ValueError(f"Pin @connekt/hub and all four optional Hub packages to {VERSION}")


def host_target():
    # Do not label a locally built musl binary as a GNU/Linux package.
    target = """process.platform + '-' + process.arch +
      (process.platform === 'linux' && !process.report.getReport().header.glibcVersionRuntime ? '-musl' : '')"""
    return subprocess.check_output(["node", "-p", target], text=True).strip()


def tarball(out, name):
    return out / f"{name[1:].replace('/', '-')}-{VERSION}.tgz"


def integrity(path):
    return "sha512-" + base64.b64encode(hashlib.sha512(path.read_bytes()).digest()).decode()


def archive_binary(archives, key, binary):
    stem = archives / f"connekt-hub-headless-v{VERSION}-{TARGETS[key]}"
    # Read only the expected member, never extract user-supplied paths.
    if key.startswith("win32-"):
        with zipfile.ZipFile(f"{stem}.zip") as zf:
            return zf.read(binary)
    with tarfile.open(f"{stem}.tar.gz", "r:gz") as tf:
        member = tf.getmember(f"./{binary}")
        if not member.isfile():
            raise ValueError(f"Expected a regular file for {binary}")
        return tf.extractfile(member).read()


def pack(out, archives, headless):
    out.mkdir(parents=True, exist_ok=True)
    targets = TARGETS if archives else [host_target()]
    for key in targets:
        if key not in TARGETS:
            raise ValueError(f"No npm Hub target for {key}")
        system, cpu = key.split("-")
        binary = "connekt-hub-headless" + (".exe" if system == "win32" else "")
        pkg = {
            "name": f"@connekt/hub-{key}",
            "version": VERSION,
            "description": f"Connekt Headless Hub for {key}, installed by @connekt/hub",
            "license": "MIT",
            "repository": "https://github.com/K0ST/Connekt.git",
            "os": [system],
            "cpu": [cpu],
            "exports": {"./binary": f"./{binary}"},
        }
        if system == "linux":
            pkg["libc"] = ["glibc"]
        with tempfile.TemporaryDirectory() as temp:
            stage = Path(temp)
            (stage / "package.json").write_text(json.dumps(pkg, indent=2) + "\n")
            for notice in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
                shutil.copyfile(ROOT / notice, stage / notice)
            data = archive_binary(archives, key, binary) if archives else headless.read_bytes()
            if not data:
                raise ValueError(f"Empty Hub binary for {key}")
            (stage / binary).write_bytes(data)
            (stage / binary).chmod(0o755)
            subprocess.run(["npm", "pack", "--silent", "--ignore-scripts", "--pack-destination", out],
                           cwd=stage, check=True)

    # Use the real SDK prepack build, including its browser and declaration checks.
    for sdk in (HUB, CLIENT):
        subprocess.run(["npm", "pack", "--silent", "--pack-destination", out], cwd=sdk, check=True)


def published(name, expected):
    spec = f"{name}@{VERSION}"
    result = subprocess.run(["npm", "view", spec, "dist.integrity", "--json", "--prefer-online"],
                            capture_output=True, text=True)
    if result.returncode:
        # Authentication and registry errors must never be treated as an absent version.
        if json.loads(result.stdout or "{}").get("error", {}).get("code") == "E404":
            return False
        raise RuntimeError(f"Could not check {spec}: {result.stderr.strip()}")
    if not result.stdout.strip() or json.loads(result.stdout) != expected:
        raise ValueError(f"{spec} already exists with different contents, refusing to continue")
    return True


def preflight(out):
    """Return the missing packages and their expected hashes in publish order."""
    # npm versions are immutable. Check all six remote versions before writing
    # anything, including when an older client already occupies this version.
    names = [f"@connekt/hub-{key}" for key in TARGETS] + ["@connekt/hub", "@connekt/client"]
    hashes = {name: integrity(tarball(out, name)) for name in names}
    return {name: digest for name, digest in hashes.items() if not published(name, digest)}


def publish(out):
    # Recheck the registry in case a version appeared after the validation job.
    for name, expected in preflight(out).items():
        subprocess.run(["npm", "publish", tarball(out, name), "--access", "public", "--ignore-scripts"],
                       check=True)
        for delay in (0, *VISIBILITY_DELAYS):
            if delay:
                print(f"Waiting {delay}s for npm to confirm {name}@{VERSION}", flush=True)
                time.sleep(delay)
            if published(name, expected):
                break
        else:
            raise RuntimeError(
                f"{name}@{VERSION} is still unavailable after npm accepted it. "
                "Wait for it to appear, then re-run failed jobs."
            )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("pack")
    build.add_argument("out", type=Path)
    source = build.add_mutually_exclusive_group(required=True)
    source.add_argument("--archives", type=Path, help="Directory with all four headless release archives")
    source.add_argument("--headless", type=Path, help="Local headless executable for this host only")
    commands.add_parser("preflight", help="Check all six versions without uploading").add_argument("out", type=Path)
    commands.add_parser("publish").add_argument("out", type=Path)
    args = parser.parse_args(argv)
    check_versions()
    out = args.out.resolve()
    if args.command == "pack":
        pack(out, args.archives, args.headless)
    elif args.command == "preflight":
        missing = preflight(out)
        print(f"Checked all six npm packages at {VERSION}. Missing: {', '.join(missing) or 'none'}")
    elif args.command == "publish":
        publish(out)


if __name__ == "__main__":
    main()
