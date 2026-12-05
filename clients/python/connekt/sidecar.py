"""Sidecar process manager for spawning `connekt-daemon --listen 127.0.0.1:0 --ready-json`."""

import json
import signal
import subprocess
import time
from typing import Any, Dict, List, Optional

from .client import ConnektClient, ConnektError


class ManagedDaemon:
    """Context-manager handle owning an `connekt-daemon` subprocess and connected client."""

    def __init__(
        self,
        ready: Dict[str, Any],
        client: ConnektClient,
        process: subprocess.Popen,
    ) -> None:
        self.ready = ready
        self.client = client
        self.process = process

    def stop(self) -> None:
        self.client.close()
        if self.process.poll() is None:
            try:
                self.process.send_signal(signal.SIGINT)
                self.process.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=2.0)
        for pipe in (self.process.stdout, self.process.stderr):
            if pipe is not None:
                try:
                    pipe.close()
                except OSError:
                    pass

    def __enter__(self) -> "ManagedDaemon":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.stop()


def spawn_daemon(
    binary_path: str = "connekt-daemon",
    listen: str = "127.0.0.1:0",
    no_adb: bool = False,
    no_usbmux: bool = False,
    no_lan_ws: bool = False,
    no_udp_discovery: bool = False,
    no_bonjour: bool = False,
    adb_reverse_port: Optional[int] = None,
    startup_timeout: float = 10.0,
) -> ManagedDaemon:
    """Spawns `connekt-daemon` with `--ready-json`, waits for readiness, and connects `ConnektClient`."""
    cmd: List[str] = [binary_path, "--listen", listen, "--ready-json"]
    if no_adb:
        cmd.append("--no-adb")
    if no_usbmux:
        cmd.append("--no-usbmux")
    if no_lan_ws:
        cmd.append("--no-lan-ws")
    if no_udp_discovery:
        cmd.append("--no-udp-discovery")
    if no_bonjour:
        cmd.append("--no-bonjour")
    if adb_reverse_port is not None:
        cmd.extend(["--adb-reverse-port", str(adb_reverse_port)])

    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )

    assert proc.stdout is not None
    deadline = time.monotonic() + startup_timeout
    ready_info: Optional[Dict[str, Any]] = None

    while time.monotonic() < deadline:
        line = proc.stdout.readline()
        if not line:
            if proc.poll() is not None:
                stderr = proc.stderr.read() if proc.stderr else ""
                raise ConnektError(
                    "INTERNAL_ERROR",
                    f"connekt-daemon exited early (code={proc.returncode}): {stderr.strip()}",
                )
            time.sleep(0.05)
            continue
        stripped = line.strip()
        if stripped.startswith("{"):
            try:
                parsed = json.loads(stripped)
                if parsed.get("event") == "ready":
                    ready_info = parsed
                    break
            except json.JSONDecodeError:
                pass

    if ready_info is None:
        proc.kill()
        raise ConnektError("TIMEOUT", f"connekt-daemon did not report ready within {startup_timeout}s")

    client = ConnektClient(base_url=ready_info["http_url"])
    client.connect(timeout=startup_timeout)
    return ManagedDaemon(ready=ready_info, client=client, process=proc)
