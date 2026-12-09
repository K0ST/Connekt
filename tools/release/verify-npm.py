#!/usr/bin/env python3
"""Install the packed SDK from a loopback-only registry, then shut it down before testing."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
from urllib.parse import unquote, urlsplit

from npm_packages import TARGETS, VERSION, host_target, integrity, tarball

# Keep both npm and the installed SDKs offline except for loopback. Isolate any
# connected phones too, so we can test a literal ConnektHub.create() safely on macOS.
SANDBOX = ["/usr/bin/sandbox-exec", "-p", """
(version 1)
(allow default)
(deny network-outbound)
(allow network-outbound (remote tcp "localhost:*"))
(deny network-outbound (remote ip "localhost:5037") (with no-log))
"""] if sys.platform == "darwin" else []


def inspect(path, name):
    with tarfile.open(path, "r:gz") as tf:
        pkg = json.load(tf.extractfile("package/package.json"))
        assert (pkg["name"], pkg["version"]) == (name, VERSION)
        assert not {"preinstall", "install", "postinstall"}.intersection(pkg.get("scripts", {}))
        files = {"package.json", "LICENSE"}
        if name in ("@connekt/client", "@connekt/hub"):
            modules = ["common", "protocol", "files"]
            if name == "@connekt/client":
                assert not pkg.get("dependencies") and not pkg.get("optionalDependencies")
                assert set(pkg["exports"]) == {".", "./protocol"}
                modules.extend(["web-files", "client"])
            else:
                assert pkg["optionalDependencies"] == {f"@connekt/hub-{key}": VERSION for key in TARGETS}
                assert set(pkg["exports"]) == {"."}
                modules.extend(["hub", "control", "sidecar", "node-files"])
            files.add("README.md")
            files.update(f"dist/{module}.{ext}" for module in modules
                         for ext in ("js", "d.ts"))
        else:
            system, cpu = name.split("hub-")[1].split("-")
            assert pkg["os"] == [system] and pkg["cpu"] == [cpu]
            assert pkg.get("libc") == (["glibc"] if system == "linux" else None)
            binary = "connekt-hub-headless" + (".exe" if system == "win32" else "")
            assert pkg["exports"]["./binary"] == "./" + binary
            assert tf.getmember("package/" + binary).mode & 0o111
            files.update({binary, "THIRD_PARTY_NOTICES.md"})
        assert set(tf.getnames()) == {"package/" + f for f in files}, tf.getnames()
        return pkg


def installs(out, tmp, host, targets):
    responses, downloads = {}, []

    class Registry(BaseHTTPRequestHandler):
        def do_GET(self):
            key = unquote(urlsplit(self.path).path.lstrip("/"))
            if key not in responses:
                return self.send_error(404)
            data = responses[key]
            archive = key.endswith(".tgz")
            if archive:
                downloads.append(key)
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream" if archive else "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Registry) as server:
        url = f"http://127.0.0.1:{server.server_port}"
        for name in ["@connekt/client", "@connekt/hub", *(f"@connekt/hub-{key}" for key in targets)]:
            path = tarball(out, name)
            pkg = inspect(path, name)
            pkg["dist"] = {"tarball": f"{url}/{path.name}", "integrity": integrity(path)}
            responses[path.name] = path.read_bytes()
            responses[name] = json.dumps({
                "name": name, "dist-tags": {"latest": VERSION}, "versions": {VERSION: pkg}
            }).encode()

        def install(label, target, *flags, locked=False):
            sdk = "@connekt/client" if label == "browser" else "@connekt/hub"
            app = tmp / label
            app.mkdir()
            if locked:
                for file in ("package.json", "package-lock.json"):
                    shutil.copyfile(tmp / "native" / file, app / file)
                command = ["ci"]
            else:
                (app / "package.json").write_text('{"name":"consumer","private":true}')
                command = ["install", sdk]
            downloads.clear()
            subprocess.run([*SANDBOX, "npm", *command, "--ignore-scripts",
                            "--no-audit", "--no-fund", "--no-update-notifier", "--fetch-retries=0",
                            f"--registry={url}", f"--cache={app / 'cache'}", "--userconfig=/dev/null",
                            *flags], cwd=app, check=True, timeout=90,
                           env={"PATH": os.environ["PATH"], "HOME": str(app), "TMPDIR": str(app)})
            assert list(json.loads((app / "package.json").read_text())["dependencies"]) == [sdk]
            names = [sdk] + ([f"@connekt/hub-{target}"] if target else [])
            assert sorted(downloads) == sorted(tarball(out, n).name for n in names), (label, downloads)
            assert sorted(p.name for p in (app / "node_modules/@connekt").iterdir()) == sorted(
                n.split("/")[1] for n in names)
            print(f"OK {label}: {', '.join(downloads)}", flush=True)

        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            install("browser", None)
            (tmp / "browser/client.mjs").write_text(
                'export * from "@connekt/client";\nexport * from "@connekt/client/protocol";\n'
            )
            install("native", host)
            install("omit", None, "--omit=optional")
            for key in targets:
                system, cpu = key.split("-")
                flags = [f"--os={system}", f"--cpu={cpu}"]
                if system == "linux":
                    flags.append("--libc=glibc")
                if key != host:
                    install("simulated " + key, key, *flags)
                if len(targets) > 1:
                    install("npm ci " + key, key, *flags, locked=True)
            install("simulated musl", None, "--os=linux", "--cpu=x64", "--libc=musl")
            install("simulated unsupported", None, "--os=linux", "--cpu=arm64", "--libc=glibc")
        finally:
            server.shutdown()
            thread.join()


def verify_types(tmp, modules):
    """Compile the installed packages without borrowing types from the other SDK."""
    modules = modules.resolve()
    tsc = ["node", str(modules / "typescript/bin/tsc"), "--strict", "--noEmit",
           "--module", "nodenext", "--target", "ES2022"]
    empty = tmp / "empty-types"
    empty.mkdir()
    web = tmp / "browser"
    (web / "web.mts").write_text("""
import { ConnektClient, type ConnectionInfo, type IncomingFile } from "@connekt/client";
const web = await ConnektClient.connect({ lan: { url: "ws://localhost/ws" } });
const state: ConnectionInfo = web.connection;
web.channel("photos").onFile(async (file: IncomingFile) => {
  if (file.meta.project === "test") await file.save();
  else file.reject();
});
web.disconnect();
""")
    subprocess.run([*tsc, "--lib", "ES2024,DOM,DOM.Iterable", "--typeRoots", str(empty),
                    "web.mts"], cwd=web, check=True, timeout=60)
    node = tmp / "native"
    (node / "hub.mts").write_text("""
import { ConnektHub, type ConnectionInfo, type FileResult, type TransportPath } from "@connekt/hub";
const transports: TransportPath[] = ["lan", "usb"];
const hub = await ConnektHub.create({ appId: "example.editor", transports, pairing: { mode: "optional" } });
const phone = await hub.waitForClient();
const state: ConnectionInfo = phone.connection;
const results: FileResult[] = await hub.channel("photos").sendFileTo(
  [phone.id], "sample.png", { meta: { project: "test" } }
);
await hub.close();
""")
    subprocess.run([*tsc, "--lib", "ES2024", "--typeRoots", str(modules / "@types"),
                    "--types", "node", "hub.mts"], cwd=node, check=True, timeout=60)
    print("OK: strict TypeScript consumers (Web without Node types, Node without DOM)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--full-hub", type=Path, required=True)
    parser.add_argument("--all-platforms", action="store_true")
    parser.add_argument("--type-tools", type=Path, metavar="NODE_MODULES",
                        help="Check types using an external installation of typescript and @types/node")
    args = parser.parse_args()
    host = host_target()
    with tempfile.TemporaryDirectory(prefix="connekt npm ") as temp:
        tmp = Path(temp)
        installs(args.out, tmp, host, TARGETS if args.all_platforms else [host])
        if args.type_tools:
            verify_types(tmp, args.type_tools)
        # Only the two native projects run code. The others check npm selection only.
        (tmp / "bin").mkdir()
        full = tmp / "bin/connekt-hub"
        shutil.copy2(args.full_hub, full)
        for label in ("native", "omit"):
            app = tmp / label
            shutil.copyfile(Path(__file__).with_suffix(".mjs"), app / "verify.mjs")
            # macOS can inspect both freshly installed executables (headless and full).
            # Let their individual SDK readiness deadlines expire before the harness watchdog.
            verify_timeout = (2 * 180 + 60) if sys.platform == "darwin" else 60
            subprocess.run([*SANDBOX, shutil.which("node"), "verify.mjs", label, VERSION, full],
                           cwd=app, check=True, timeout=verify_timeout,
                           env={"PATH": "", "HOME": str(app), "TMPDIR": str(app)})


if __name__ == "__main__":
    main()
