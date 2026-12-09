"""Start and stop the Hub owned by this application."""

import json
import os
from pathlib import Path
import queue
import signal
import subprocess
import sys
import threading
import time
from typing import Any, Dict, List, Optional, Sequence, Tuple

from ._control import ControlConnection, ConnektError

# macOS may inspect a freshly installed executable before its first instruction.
DEFAULT_STARTUP_TIMEOUT = 180.0 if sys.platform == "darwin" else 10.0


def _close_pipes(proc: subprocess.Popen) -> None:
    for pipe in (proc.stdin, proc.stdout, proc.stderr):
        if pipe is not None:
            try:
                pipe.close()
            except OSError:
                pass


def _terminate_and_reap(proc: subprocess.Popen, graceful: bool = True) -> None:
    if proc.poll() is None:
        if graceful:
            try:
                proc.send_signal(signal.SIGINT)
                proc.wait(timeout=3.0)
            except (subprocess.TimeoutExpired, OSError, ValueError):
                try:
                    proc.kill()
                    proc.wait(timeout=2.0)
                except (subprocess.TimeoutExpired, OSError):
                    pass
        else:
            try:
                proc.kill()
                proc.wait(timeout=2.0)
            except (subprocess.TimeoutExpired, OSError):
                pass
    _close_pipes(proc)


class ManagedDaemon:
    """Context-manager handle owning a `connekt-hub` subprocess and connected client."""

    def __init__(
        self,
        ready: Dict[str, Any],
        client: ControlConnection,
        process: subprocess.Popen,
    ) -> None:
        self.ready = ready
        self.client = client
        self.process = process

    def stop(self) -> None:
        try:
            self.client.close()
        finally:
            _terminate_and_reap(self.process, graceful=True)

    def __enter__(self) -> "ManagedDaemon":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.stop()


def spawn_daemon(
    binary_path: str,
    listen: str = "127.0.0.1:0",
    transports: Optional[Sequence[str]] = None,
    pairing_mode: Optional[str] = None,
    pairing_methods: Optional[Sequence[str]] = None,
    pairing_dir: Optional[str] = None,
    android_usb: Optional[Dict[str, Any]] = None,
    adb_reverse_port: Optional[int] = None,
    usbmux_port_range: Optional[Tuple[int, int]] = None,
    lan_discovery_port: Optional[int] = None,
    enable_udp_discovery: Optional[bool] = None,
    enable_bonjour: Optional[bool] = None,
    startup_timeout: float = DEFAULT_STARTUP_TIMEOUT,
    token: Optional[str] = None,
    app_id: Optional[str] = None,
) -> ManagedDaemon:
    """Spawns `connekt-hub` with `--ready-json`, waits for readiness, and connects `ControlConnection`."""
    cmd: List[str] = [binary_path, "--listen", listen, "--ready-json"]
    app_id = (app_id or "").strip()
    if app_id:
        cmd.extend(["--app-id", app_id])
    if transports is not None:
        cmd.extend(["--transports", ",".join(transports)])
    if pairing_mode is not None:
        cmd.extend(["--pairing-mode", pairing_mode])
    if pairing_methods is not None:
        cmd.extend(["--pairing-methods", ",".join(pairing_methods)])
    if pairing_dir is not None:
        if not str(pairing_dir).strip():
            raise ConnektError("INVALID_REQUEST", "Expected a pairing directory")
        cmd.extend(["--pairing-dir", str(Path(pairing_dir).resolve())])
    if android_usb is not None:
        cmd.extend(["--android-usb", json.dumps(android_usb)])
    if enable_udp_discovery is False:
        cmd.append("--no-udp-discovery")
    if enable_bonjour is False:
        cmd.append("--no-bonjour")
    if lan_discovery_port is not None:
        cmd.extend(["--discovery-port", str(lan_discovery_port)])
    if adb_reverse_port is not None:
        cmd.extend(["--adb-reverse-port", str(adb_reverse_port)])
    if usbmux_port_range is not None:
        cmd.extend(["--usbmux-port-start", str(usbmux_port_range[0])])
        cmd.extend(["--usbmux-port-end", str(usbmux_port_range[1])])
    explicit_token = token.strip() if isinstance(token, str) else ""
    if explicit_token:
        cmd.extend(["--auth-token", explicit_token])

    try:
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            env={**os.environ, "CONNEKT_MANAGED_STDIN": "1"},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            errors="replace",
            bufsize=1,
        )
    except OSError as exc:
        raise ConnektError(
            "INTERNAL_ERROR",
            f"failed to spawn '{binary_path}': {exc}",
        ) from exc

    assert proc.stdout is not None
    assert proc.stderr is not None

    # Drain stdout/stderr on daemon threads so startup_timeout is strictly honored across all
    # platforms (POSIX and Windows) without blocking indefinitely inside `stdout.readline()`.
    ready_queue: "queue.Queue[Optional[Dict[str, Any]]]" = queue.Queue(maxsize=1)
    stderr_chunks: List[str] = []
    stderr_done = threading.Event()

    def _read_stdout() -> None:
        announced = False
        try:
            assert proc.stdout is not None
            for raw_line in proc.stdout:
                if announced or not raw_line.lstrip().startswith("{"):
                    continue
                try:
                    parsed = json.loads(raw_line)
                except json.JSONDecodeError:
                    continue
                if isinstance(parsed, dict) and parsed.get("event") == "ready":
                    ready_queue.put(parsed)
                    # Keep draining logs without retaining them for the life of the Hub.
                    announced = True
        except (OSError, ValueError):
            pass
        finally:
            if not announced:
                ready_queue.put(None)

    def _read_stderr() -> None:
        total = 0
        try:
            assert proc.stderr is not None
            while True:
                chunk = proc.stderr.read(4096)
                if not chunk:
                    break
                if total < 16384:
                    stderr_chunks.append(chunk)
                    total += len(chunk)
        except (OSError, ValueError):
            pass
        finally:
            stderr_done.set()

    threading.Thread(target=_read_stdout, daemon=True).start()
    threading.Thread(target=_read_stderr, daemon=True).start()

    deadline = time.monotonic() + max(0.0, startup_timeout)
    try:
        ready_info = ready_queue.get(timeout=max(0.0, deadline - time.monotonic()))
    except queue.Empty:
        _terminate_and_reap(proc, graceful=False)
        stderr_done.wait(timeout=0.1)
        stderr_text = "".join(stderr_chunks).strip()
        detail = f" ({stderr_text})" if stderr_text else ""
        raise ConnektError(
            "TIMEOUT",
            f"connekt-hub did not report ready within {startup_timeout}s{detail}",
        ) from None

    if ready_info is None:
        if proc.poll() is None:
            try:
                proc.wait(timeout=min(0.2, max(0.0, deadline - time.monotonic())))
            except subprocess.TimeoutExpired:
                pass
        stderr_done.wait(timeout=0.1)
        stderr_text = "".join(stderr_chunks).strip()
        code = proc.returncode
        _terminate_and_reap(proc, graceful=False)
        detail = f": {stderr_text}" if stderr_text else ""
        raise ConnektError("INTERNAL_ERROR", f"connekt-hub exited early (code={code}){detail}")

    client = None
    try:
        url = ready_info.get("http_url")
        if not isinstance(url, str) or not url.startswith(("http://", "https://")):
            raise ConnektError("INTERNAL_ERROR", "Hub ready event is missing a valid http_url")
        client = ControlConnection(base_url=url, token=explicit_token or ready_info.get("auth_token"),
                               app_id=app_id or ready_info.get("app_id"))
        if app_id and ready_info.get("app_id") != app_id:
            raise ConnektError("APP_ID_MISMATCH", "The started Hub did not accept this app ID")
        remaining = deadline - time.monotonic()
        if remaining <= 0.0:
            raise ConnektError(
                "TIMEOUT",
                f"connekt-hub startup timed out before control connect ({startup_timeout}s)",
            )
        client.connect(timeout=remaining)
    except Exception:
        if client is not None:
            client.close()
        _terminate_and_reap(proc, graceful=False)
        raise
    return ManagedDaemon(ready=ready_info, client=client, process=proc)
