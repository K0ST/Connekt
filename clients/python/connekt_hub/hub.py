"""The Python application's local Hub."""

import atexit
import logging
import os
from pathlib import Path
import threading
import time
from typing import Any, Callable, Dict, List, Optional

from . import _control, _process
from ._control import ConnektChannel, ConnektError, OutboundStream, Payload, PayloadInput, Subscription

__all__ = ["ClientChannel", "ConnectedClient", "ConnektHub"]


def _bundled_binary() -> Path:
    name = "connekt-hub-headless" + (".exe" if os.name == "nt" else "")
    binary = Path(__file__).resolve().parent / "bin" / name
    if not binary.is_file():
        raise ConnektError(
            "HUB_NOT_FOUND",
            "The installed package is missing its Hub. Reinstall the wheel for this computer "
            "with 'python -m pip install --force-reinstall connekt-hub'.",
        )
    return binary


class ClientChannel:
    """A channel addressed to one connected client."""

    def __init__(self, channel: ConnektChannel, client_id: str) -> None:
        self._channel = channel
        self._id = client_id

    def send(self, data: PayloadInput) -> int:
        return self._channel.send_to(self._id, data)

    def request(self, data: PayloadInput = "", timeout_ms: Optional[int] = None) -> Payload:
        return self._channel.request_to(self._id, data, timeout_ms=timeout_ms)

    def open_stream(self, meta: Optional[Dict[str, str]] = None) -> OutboundStream:
        return self._channel.open_stream(self._id, meta)


class ConnectedClient:
    """An app or browser tab connected to this Hub."""

    def __init__(self, control: _control.ControlConnection, peer: _control.PeerInfo) -> None:
        self._control = control
        self.id = peer.peer_id
        self.device_id = peer.device_id
        self.package_name = peer.package_name
        self.app_name = peer.app_name
        self.platform = peer.platform
        self.model = peer.model

    def channel(self, name: str) -> ClientChannel:
        return ClientChannel(self._control.channel(name), self.id)


ClientListener = Callable[[ConnectedClient], None]


class ConnektHub:
    """Use `with ConnektHub.create() as hub:` to run a Hub for the lifetime of a block."""

    def __init__(self, runtime: _process.ManagedDaemon) -> None:
        self._runtime = runtime
        self._closed = False
        self._changed = threading.Condition()
        self._clients: Dict[str, ConnectedClient] = {}
        self._connected: List[ClientListener] = []
        self._disconnected: List[ClientListener] = []
        with self._changed:
            self._subscription = runtime.client.on_peers_changed(self._update)
            self._update(runtime.client.peers)
        atexit.register(self.close)

    @classmethod
    def create(
        cls,
        *,
        app_id: Optional[str] = None,
        usb: bool = True,
        wifi: bool = False,
        default_timeout_ms: int = 5000,
        startup_timeout: float = 10.0,
    ) -> "ConnektHub":
        """Start the installed Hub on a free local port and wait until it is ready."""
        runtime = _process.spawn_daemon(
            binary_path=str(_bundled_binary()),
            listen="0.0.0.0:0" if wifi else "127.0.0.1:0",
            no_adb=not usb,
            no_usbmux=not usb,
            app_id=app_id,
            startup_timeout=startup_timeout,
        )
        runtime.client.default_timeout_ms = default_timeout_ms
        return cls(runtime)

    def __enter__(self) -> "ConnektHub":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def close(self) -> None:
        """Disconnect and stop this Hub. Repeated calls have no effect."""
        with self._changed:
            if self._closed:
                return
            self._closed = True
            self._clients.clear()
            self._connected.clear()
            self._disconnected.clear()
            self._changed.notify_all()
        atexit.unregister(self.close)
        self._subscription.cancel()
        self._runtime.stop()

    @property
    def url(self) -> str:
        """Local WebSocket URL for a client running on this computer."""
        return self._runtime.ready["device_ws_url"]

    @property
    def lan_urls(self) -> List[str]:
        """Addresses for clients on the local network when Wi-Fi is enabled."""
        return list(self._runtime.ready["lan_urls"])

    @property
    def clients(self) -> List[ConnectedClient]:
        with self._changed:
            return list(self._clients.values())

    def health(self) -> Dict[str, Any]:
        return self._runtime.client.health()

    def channel(self, name: str) -> ConnektChannel:
        return self._runtime.client.channel(name)

    def wait_for_client(
        self,
        *,
        id: Optional[str] = None,
        device_id: Optional[str] = None,
        package_name: Optional[str] = None,
        timeout_ms: int = 30000,
    ) -> ConnectedClient:
        """Return one matching client, waiting up to timeout_ms if none is online."""
        deadline = time.monotonic() + timeout_ms / 1000
        with self._changed:
            while True:
                if self._closed or self._runtime.process.poll() is not None:
                    raise ConnektError("HUB_CLOSED", "The Hub is closed")
                matches = [
                    c for c in self._clients.values()
                    if (id is None or c.id == id)
                    and (device_id is None or c.device_id == device_id)
                    and (package_name is None or c.package_name == package_name)
                ]
                if len(matches) > 1:
                    raise ConnektError(
                        "INVALID_REQUEST",
                        "Several clients match. Specify id, device_id or package_name.",
                    )
                if matches:
                    return matches[0]
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise ConnektError("TIMEOUT", "Timed out waiting for a matching client")
                # Also notice an unexpected process exit, even without a client event.
                self._changed.wait(min(remaining, 0.25))

    def on_client_connected(self, listener: ClientListener) -> Subscription:
        return self._listen(self._connected, listener)

    def on_client_disconnected(self, listener: ClientListener) -> Subscription:
        return self._listen(self._disconnected, listener)

    def _listen(self, listeners: List[ClientListener], listener: ClientListener) -> Subscription:
        with self._changed:
            listeners.append(listener)

        def cancel() -> None:
            with self._changed:
                if listener in listeners:
                    listeners.remove(listener)

        return Subscription(cancel)

    def _update(self, peers: List[_control.PeerInfo]) -> None:
        with self._changed:
            if self._closed:
                return
            before = self._clients
            self._clients = {
                peer.peer_id: ConnectedClient(self._runtime.client, peer)
                for peer in peers if peer.transports
            }
            events = [
                (client, self._disconnected.copy())
                for key, client in before.items() if key not in self._clients
            ] + [
                (client, self._connected.copy())
                for key, client in self._clients.items() if key not in before
            ]
            self._changed.notify_all()
        for client, listeners in events:
            for listener in listeners:
                try:
                    listener(client)
                except Exception:
                    logging.getLogger(__name__).exception("Client listener failed")
