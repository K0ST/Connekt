"""Plan a tagged release using read-only requests. No upload credentials are needed."""

import hashlib
import json
import os
from pathlib import Path
import sys
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from npm_packages import TARGETS, VERSION


def fetch(url, *, token=None):
    headers = {"User-Agent": "Connekt-release-check"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    try:
        with urlopen(Request(url, headers=headers), timeout=30) as response:
            if response.status != 200:
                raise RuntimeError(f"Unexpected status {response.status} for {url}")
            return response.read()
    except HTTPError as error:
        if error.code == 404:
            return None
        raise


def check_pypi(wheels):
    paths = list(wheels.glob(f"connekt_hub-{VERSION}-*.whl"))
    if len(paths) != len(TARGETS):
        raise ValueError(f"Expected {len(TARGETS)} wheels in {wheels}")
    release = fetch(f"https://pypi.org/pypi/connekt-hub/{VERSION}/json")
    if release is None:
        return True
    existing = {f["filename"]: f["digests"]["sha256"] for f in json.loads(release)["urls"]}
    missing = False
    for path in paths:
        if path.name not in existing:
            missing = True
        elif existing[path.name] != hashlib.sha256(path.read_bytes()).hexdigest():
            raise ValueError(f"Different contents already published to PyPI for {path.name}")
    return missing


def enabled(env, name):
    value = env.get(name, "").lower()
    if value not in ("", "true", "false"):
        raise ValueError(f"Expected true or false for {name}")
    return value == "true"


def plan(wheels, env):
    if not enabled(env, "ENABLE_NPM_PUBLISH") or not enabled(env, "NPM_READY"):
        raise ValueError("Publishing requires ENABLE_NPM_PUBLISH=true and NPM_TOKEN. No release started.")

    repo = env["GITHUB_REPOSITORY"]
    release = fetch(f"https://api.github.com/repos/{repo}/releases/tags/v{VERSION}", token=env["GH_TOKEN"])
    if release is not None and not enabled(env, "ALLOW_OVERWRITE"):
        raise ValueError(f"GitHub Release v{VERSION} already exists. Refusing to overwrite it.")

    # Only emit positive upload decisions after all enabled services have responded.
    jobs = dict(sdk=False, noop=False, crate=False, pypi=False)
    if enabled(env, "ENABLE_MAVEN_CENTRAL"):
        base = "https://repo1.maven.org/maven2/dev/mobra"
        for key, artifact in (("sdk", "connekt-client"), ("noop", "connekt-client-no-op")):
            jobs[key] = fetch(f"{base}/{artifact}/{VERSION}/{artifact}-{VERSION}.pom") is None
        if (jobs["sdk"] or jobs["noop"]) and not enabled(env, "MAVEN_READY"):
            raise ValueError("Missing Maven Central credentials or signing key settings.")

    if enabled(env, "ENABLE_CRATES_PUBLISH"):
        jobs["crate"] = fetch(f"https://crates.io/api/v1/crates/connekt-hub/{VERSION}") is None
        if jobs["crate"] and not enabled(env, "CARGO_READY"):
            raise ValueError("Missing CARGO_REGISTRY_TOKEN.")

    if enabled(env, "ENABLE_PYPI_PUBLISH"):
        jobs["pypi"] = check_pypi(wheels)
    return jobs


if __name__ == "__main__":
    uploads = plan(Path(sys.argv[1]), os.environ)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        for name, publish in uploads.items():
            print(f"publish_{name}={str(publish).lower()}", file=output)
    print("Pending after npm:", ", ".join(["GitHub Release"] + [k for k, v in uploads.items() if v]))
