"""The Python application's local Hub."""

import atexit
from dataclasses import asdict, dataclass, field
import logging
import math
import os
from pathlib import Path
import threading
import time
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple, Union

from . import _control, _process
from ._files import FileProgress, FileReceipt, PathInput
from ._control import (
    ConnektChannel,
    ConnektError,
    IncomingPairingRequest,
    OutboundStream,
    PairingCode,
    Payload,
    PayloadInput,
    Subscription,
)

__all__ = [
    "AdvancedOptions",
    "AndroidUsbConfig",
    "ClientChannel",
    "ConnectedClient",
    "ConnectionInfo",
    "ConnektHub",
    "IncomingPairingRequest",
    "PairingCode",
    "PairingConfig",
    "PathInfo",
    "PathInput",
    "UsbAccessoryIdentity",
]


@dataclass(frozen=True)
class UsbAccessoryIdentity:
    manufacturer: str = "Connekt"
    model: str = "Connekt Hub"
    description: str = "Connect to Connekt Hub"

    def __post_init__(self) -> None:
        for value in (self.manufacturer, self.model, self.description):
            if not isinstance(value, str) or not value.strip() or "\x00" in value or len(value.encode("utf-8")) > 255:
                raise ConnektError("INVALID_REQUEST", "Invalid Android USB accessory string")


@dataclass(frozen=True)
class AndroidUsbConfig:
    mode: str = "auto"
    accessory: UsbAccessoryIdentity = field(default_factory=UsbAccessoryIdentity)

    def __post_init__(self) -> None:
        if self.mode not in ("auto", "adb", "aoa"):
            raise ConnektError("INVALID_REQUEST", "android_usb.mode must be auto, adb or aoa")
        acc = self.accessory
        if isinstance(acc, dict):
            if set(acc.keys()) - {"manufacturer", "model", "description"}:
                raise ConnektError("INVALID_REQUEST", "android_usb.accessory supports manufacturer, model, and description")
            acc = UsbAccessoryIdentity(**acc)
            object.__setattr__(self, "accessory", acc)
        if not isinstance(acc, UsbAccessoryIdentity):
            raise ConnektError("INVALID_REQUEST", "android_usb.accessory must be a UsbAccessoryIdentity")


@dataclass(frozen=True)
class PairingConfig:
    """LAN pairing policy, allowed bootstrap methods, and optional storage directory."""

    mode: str = "required"
    methods: Optional[Sequence[str]] = None
    dir: Optional[PathInput] = None

    def __post_init__(self) -> None:
        if self.mode not in ("required", "optional"):
            raise ConnektError("INVALID_REQUEST", "pairing.mode must be required or optional")
        if self.methods is not None:
            if not isinstance(self.methods, (list, tuple)):
                raise ConnektError("INVALID_REQUEST", "pairing.methods must be a sequence")
            seen = set()
            items: List[str] = []
            for method in self.methods:
                if method not in ("usb", "code", "approval") or method in seen:
                    raise ConnektError("INVALID_REQUEST", "pairing.methods must list unique values (usb, code, or approval)")
                seen.add(method)
                items.append(method)
            object.__setattr__(self, "methods", tuple(items))
        if self.dir is not None:
            if not isinstance(self.dir, (str, os.PathLike)) or not str(self.dir).strip():
                raise ConnektError("INVALID_REQUEST", "pairing.dir must be a non-empty path")
            object.__setattr__(self, "dir", str(self.dir))


@dataclass(frozen=True)
class AdvancedOptions:
    """Low-level transport and runtime overrides.

    Prefer ``startup_timeout_ms`` (milliseconds) to set the Hub startup timeout.
    ``startup_timeout`` (seconds) is kept as a backwards-compatible alias; passing
    both with conflicting values raises ``ValueError``.
    """

    startup_timeout: Optional[float] = None
    adb_reverse_port: Optional[int] = None
    usbmux_port_range: Optional[Tuple[int, int]] = None
    lan_discovery_port: Optional[int] = None
    enable_udp_discovery: Optional[bool] = None
    enable_bonjour: Optional[bool] = None
    binary_path: Optional[PathInput] = None
    startup_timeout_ms: Optional[int] = None

    def __post_init__(self) -> None:
        if self.startup_timeout_ms is not None:
            if (isinstance(self.startup_timeout_ms, bool)
                    or not isinstance(self.startup_timeout_ms, int)
                    or self.startup_timeout_ms <= 0):
                raise ValueError("advanced.startup_timeout_ms must be a positive integer")
        if self.startup_timeout is not None:
            if (isinstance(self.startup_timeout, bool)
                    or not isinstance(self.startup_timeout, (int, float))
                    or not math.isfinite(self.startup_timeout)
                    or self.startup_timeout <= 0):
                raise ValueError("advanced.startup_timeout must be a positive number")
        if self.startup_timeout_ms is not None and self.startup_timeout is not None:
            if abs(self.startup_timeout * 1000.0 - self.startup_timeout_ms) > 1e-6:
                raise ValueError(
                    "Conflicting startup_timeout and startup_timeout_ms values; specify only one"
                )
        if self.usbmux_port_range is not None:
            rng = self.usbmux_port_range
            if (not isinstance(rng, (list, tuple)) or len(rng) != 2
                    or not all(isinstance(v, int) and not isinstance(v, bool) for v in rng)
                    or rng[0] < 1 or rng[1] > 65535 or rng[0] > rng[1]):
                raise ConnektError("INVALID_REQUEST", "advanced.usbmux_port_range must be (start, end) within 1..65535")
            object.__setattr__(self, "usbmux_port_range", (rng[0], rng[1]))
        if self.binary_path is not None:
            if not isinstance(self.binary_path, (str, os.PathLike)):
                raise ConnektError("INVALID_REQUEST", "advanced.binary_path must be a non-empty path")
            resolved = os.fspath(self.binary_path)
            if not isinstance(resolved, str) or not resolved.strip():
                raise ConnektError("INVALID_REQUEST", "advanced.binary_path must be a non-empty path")
            object.__setattr__(self, "binary_path", resolved)


def _validate_transports(transports: Optional[Sequence[str]]) -> Optional[Tuple[str, ...]]:
    if transports is None:
        return None
    if not isinstance(transports, (list, tuple)) or not transports:
        raise ConnektError("INVALID_REQUEST", "transports must list unique paths (usb or lan)")
    seen = set()
    out: List[str] = []
    for path in transports:
        if path not in ("usb", "lan") or path in seen:
            raise ConnektError("INVALID_REQUEST", "transports must list unique paths (usb or lan)")
        seen.add(path)
        out.append(path)
    return tuple(out)


@dataclass(frozen=True)
class PathInfo:
    """Live health and directional performance metrics for one active transport path."""

    transport: str
    group: str
    healthy: bool
    rtt_ms: Optional[int] = None
    jitter_ms: Optional[int] = None
    tx_bytes_per_sec: int = 0
    rx_bytes_per_sec: int = 0
    queued_bytes: int = 0

    @classmethod
    def _from_dict(cls, raw: Dict[str, Any]) -> "PathInfo":
        rtt = raw.get("rtt_ms")
        jitter = raw.get("jitter_ms")
        return cls(
            transport=str(raw.get("transport", "")),
            group=str(raw.get("group", "")),
            healthy=bool(raw.get("healthy", False)),
            rtt_ms=int(rtt) if isinstance(rtt, (int, float)) else None,
            jitter_ms=int(jitter) if isinstance(jitter, (int, float)) else None,
            tx_bytes_per_sec=int(raw.get("tx_bytes_per_sec", 0)),
            rx_bytes_per_sec=int(raw.get("rx_bytes_per_sec", 0)),
            queued_bytes=int(raw.get("queued_bytes", 0)),
        )


@dataclass(frozen=True)
class ConnectionInfo:
    """A snapshot of the path in use, standbys and the most recent switch."""

    status: str
    active: Optional[str]
    standby: Tuple[str, ...]
    blocked: Tuple[str, ...]
    reason: str
    paths: Tuple[PathInfo, ...] = ()

    @classmethod
    def _from_peer(cls, peer: _control.PeerInfo) -> "ConnectionInfo":
        if peer.connection is not None:
            info = peer.connection
            raw_paths = info.get("paths")
            if isinstance(raw_paths, list):
                paths = tuple(PathInfo._from_dict(p) for p in raw_paths if isinstance(p, dict))
            else:
                paths = tuple(
                    PathInfo(
                        transport=t,
                        group="usb" if t in ("adb", "aoa", "usbmux") else t if t in ("lan", "relay") else "custom",
                        healthy=info.get("status") == "connected",
                    )
                    for t in peer.transports
                )
            return cls(info["status"], info.get("active"), tuple(info["standby"]),
                       tuple(info["blocked"]), info["reason"], paths)
        if not peer.transports:
            return cls("recovering", None, (), (), "all_links_lost", ())
        active = peer.active_transport if peer.active_transport in peer.transports else peer.transports[0]
        paths = tuple(
            PathInfo(
                transport=t,
                group="usb" if t in ("adb", "aoa", "usbmux") else t if t in ("lan", "relay") else "custom",
                healthy=True,
            )
            for t in peer.transports
        )
        return cls("connected", active, tuple(t for t in peer.transports if t != active), (), "connected", paths)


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

    def send_file(
        self,
        source: PathInput,
        *,
        id: Optional[str] = None,
        name: Optional[str] = None,
        mime: Optional[str] = None,
        meta: Optional[Dict[str, str]] = None,
        timeout_ms: int = 30_000,
        on_progress: Optional[Callable[[FileProgress], None]] = None,
        cancel_event: Optional[threading.Event] = None,
        max_bytes_per_sec: Optional[int] = None,
    ) -> FileReceipt:
        """Send a file to this Client and wait for verified save."""
        return self._channel.send_file_to(
            self._id,
            source,
            id=id,
            name=name,
            mime=mime,
            meta=meta,
            timeout_ms=timeout_ms,
            on_progress=on_progress,
            cancel_event=cancel_event,
            max_bytes_per_sec=max_bytes_per_sec,
        )

    def open_stream(self, meta: Optional[Dict[str, str]] = None) -> OutboundStream:
        return self._channel.open_stream(self._id, meta)


class ConnectedClient:
    """An app or browser tab connected to this Hub."""

    def __init__(self, control: _control.ControlConnection, peer: _control.PeerInfo,
                 lookup: Optional[Callable[[str], ConnectionInfo]] = None) -> None:
        self._lookup = lookup or (lambda _: ConnectionInfo._from_peer(peer))
        self._control = control
        self.id = peer.peer_id
        self.device_id = peer.device_id
        self.package_name = peer.package_name
        self.app_name = peer.app_name
        self.platform = peer.platform
        self.model = peer.model

    @property
    def connection(self) -> ConnectionInfo:
        return self._lookup(self.id)

    def channel(self, name: str) -> ClientChannel:
        return ClientChannel(self._control.channel(name), self.id)


ClientListener = Callable[[ConnectedClient], None]


class ConnektHub:
    """Use `with ConnektHub.create() as hub:` to run a Hub for the lifetime of a block."""

    def __init__(
        self,
        runtime: _process.ManagedDaemon,
        transports: Optional[Tuple[str, ...]] = None,
        allow_lan: bool = True,
        pairing_methods: Tuple[str, ...] = ("usb", "code", "approval"),
    ) -> None:
        self._transports = transports
        self._allow_lan = allow_lan
        self._pairing_methods = pairing_methods
        self._runtime = runtime
        self._closed = False
        self._changed = threading.Condition()
        self._clients: Dict[str, ConnectedClient] = {}
        self._connections: Dict[str, ConnectionInfo] = {}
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
        transports: Optional[Sequence[str]] = None,
        pairing: Optional[Union[PairingConfig, Dict[str, Any]]] = None,
        android_usb: Optional[Union[AndroidUsbConfig, Dict[str, Any]]] = None,
        request_timeout_ms: int = 5000,
        advanced: Optional[Union[AdvancedOptions, Dict[str, Any]]] = None,
    ) -> "ConnektHub":
        """Start the installed Hub on a free local port and wait until it is ready."""
        normalized_transports = _validate_transports(transports)
        allow_usb = normalized_transports is None or "usb" in normalized_transports
        allow_lan = normalized_transports is None or "lan" in normalized_transports

        pairing_cfg: Optional[PairingConfig] = None
        if pairing is not None:
            if not allow_lan:
                raise ConnektError("INVALID_REQUEST", "pairing requires 'lan' in transports")
            if isinstance(pairing, dict):
                if set(pairing.keys()) - {"mode", "methods", "dir"}:
                    raise ConnektError("INVALID_REQUEST", "pairing supports only mode, methods, and dir")
                pairing_cfg = PairingConfig(**pairing)
            elif isinstance(pairing, PairingConfig):
                pairing_cfg = pairing
            else:
                raise ConnektError("INVALID_REQUEST", "pairing must be a PairingConfig or dict")
            if pairing_cfg.methods is not None and "usb" in pairing_cfg.methods and not allow_usb:
                raise ConnektError("INVALID_REQUEST", "pairing.methods entry 'usb' requires 'usb' in transports")

        usb_cfg: Optional[AndroidUsbConfig] = None
        if android_usb is not None:
            if not allow_usb:
                raise ConnektError("INVALID_REQUEST", "android_usb requires 'usb' in transports")
            if isinstance(android_usb, dict):
                if set(android_usb.keys()) - {"mode", "accessory"}:
                    raise ConnektError("INVALID_REQUEST", "android_usb supports only mode and accessory")
                usb_cfg = AndroidUsbConfig(**android_usb)
            elif isinstance(android_usb, AndroidUsbConfig):
                usb_cfg = android_usb
            else:
                raise ConnektError("INVALID_REQUEST", "android_usb must be an AndroidUsbConfig or dict")

        if isinstance(request_timeout_ms, bool) or not isinstance(request_timeout_ms, int) or request_timeout_ms <= 0:
            raise ConnektError("INVALID_REQUEST", "request_timeout_ms must be a positive integer")

        adv_cfg: Optional[AdvancedOptions] = None
        if advanced is not None:
            if isinstance(advanced, dict):
                allowed_adv = {
                    "startup_timeout", "startup_timeout_ms", "adb_reverse_port", "usbmux_port_range",
                    "lan_discovery_port", "enable_udp_discovery", "enable_bonjour", "binary_path",
                }
                if set(advanced.keys()) - allowed_adv:
                    raise ConnektError("INVALID_REQUEST", "Unknown key in advanced options")
                adv_cfg = AdvancedOptions(**advanced)
            elif isinstance(advanced, AdvancedOptions):
                adv_cfg = advanced
            else:
                raise ConnektError("INVALID_REQUEST", "advanced must be an AdvancedOptions or dict")

        open_lan = allow_lan and pairing_cfg is not None and pairing_cfg.mode == "optional"
        binary = os.fspath(adv_cfg.binary_path) if adv_cfg and adv_cfg.binary_path else str(_bundled_binary())
        if adv_cfg is not None and adv_cfg.startup_timeout_ms is not None:
            startup_timeout = adv_cfg.startup_timeout_ms / 1000.0
        elif adv_cfg is not None and adv_cfg.startup_timeout is not None:
            startup_timeout = float(adv_cfg.startup_timeout)
        else:
            startup_timeout = _process.DEFAULT_STARTUP_TIMEOUT
        runtime = _process.spawn_daemon(
            binary_path=binary,
            listen="0.0.0.0:0" if open_lan else "127.0.0.1:0",
            app_id=app_id,
            transports=list(normalized_transports) if normalized_transports is not None else None,
            pairing_mode=pairing_cfg.mode if pairing_cfg is not None else None,
            pairing_methods=list(pairing_cfg.methods) if pairing_cfg is not None and pairing_cfg.methods is not None else None,
            pairing_dir=os.fspath(pairing_cfg.dir) if pairing_cfg is not None and pairing_cfg.dir is not None else None,
            android_usb=asdict(usb_cfg) if usb_cfg is not None else None,
            adb_reverse_port=adv_cfg.adb_reverse_port if adv_cfg else None,
            usbmux_port_range=adv_cfg.usbmux_port_range if adv_cfg else None,
            lan_discovery_port=adv_cfg.lan_discovery_port if adv_cfg else None,
            enable_udp_discovery=adv_cfg.enable_udp_discovery if adv_cfg else None,
            enable_bonjour=adv_cfg.enable_bonjour if adv_cfg else None,
            startup_timeout=startup_timeout,
        )
        runtime.client.default_timeout_ms = request_timeout_ms
        if not allow_lan:
            effective_methods: Tuple[str, ...] = ()
        elif pairing_cfg is not None and pairing_cfg.methods is not None:
            effective_methods = tuple(pairing_cfg.methods)
        else:
            effective_methods = ("usb", "code", "approval") if allow_usb else ("code", "approval")
        return cls(runtime, normalized_transports, allow_lan, effective_methods)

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
            self._connections.clear()
            self._connected.clear()
            self._disconnected.clear()
            self._changed.notify_all()
        atexit.unregister(self.close)
        self._subscription.cancel()
        self._runtime.stop()

    @property
    def url(self) -> str:
        """Local WebSocket URL for a client running on this computer."""
        if not self._runtime.ready.get("lan_ws_enabled", True):
            raise ConnektError("INVALID_REQUEST", "Web Clients require 'lan' in transports")
        return self._runtime.ready["device_ws_url"]

    @property
    def lan_urls(self) -> List[str]:
        """Addresses for clients on the local network when LAN unpaired access is enabled."""
        return list(self._runtime.ready.get("lan_urls") or ())

    @property
    def paired_lan_urls(self) -> List[str]:
        """Encrypted LAN addresses for paired clients."""
        return list(self._runtime.ready.get("paired_lan_urls") or ())

    @property
    def clients(self) -> List[ConnectedClient]:
        with self._changed:
            return list(self._clients.values())

    def list_android_usb_devices(self) -> List[Dict[str, Any]]:
        return self._runtime.client.list_android_usb_devices()

    def list_paired_clients(self) -> List[str]:
        return self._runtime.client.list_paired_clients()

    def forget_client(self, peer_id: str) -> bool:
        return self._runtime.client.forget_client(peer_id)

    def create_pairing_code(
        self,
        *,
        ttl_ms: Optional[int] = None,
        max_uses: Optional[int] = None,
    ) -> PairingCode:
        """Create a one-time 6-digit wireless pairing code and QR URI."""
        if not self._allow_lan or "code" not in self._pairing_methods:
            raise ConnektError("INVALID_REQUEST", "pairing method 'code' is not enabled")
        return self._runtime.client.create_pairing_code(ttl_ms=ttl_ms, max_uses=max_uses)

    def on_pairing_request(
        self,
        listener: Callable[[IncomingPairingRequest], None],
    ) -> Subscription:
        """Listen for wireless approval pairing requests from LAN clients."""
        if not self._allow_lan or "approval" not in self._pairing_methods:
            raise ConnektError("INVALID_REQUEST", "pairing method 'approval' is not enabled")
        return self._runtime.client.on_pairing_request(listener)

    def connect_android_usb(self, device_id: str) -> str:
        """Connect the USB device selected by the user and return the Android USB method."""
        return self._runtime.client.connect_android_usb(device_id)

    def health(self) -> Dict[str, Any]:
        return self._runtime.client.health()

    @property
    def message_handler_rejections(self) -> int:
        """Cumulative ordinary messages omitted due to local callback overload."""
        return self._runtime.client.message_handler_rejections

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
                    message = "Timed out waiting for a matching client"
                    if self._transports:
                        message += ". Check transports on both ends. USB requires a verified cable."
                    raise ConnektError("TIMEOUT", message)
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

    def _connection(self, peer_id: str) -> ConnectionInfo:
        with self._changed:
            return self._connections.get(peer_id) or ConnectionInfo("disconnected", None, (), (), "disconnected")

    def _update(self, peers: List[_control.PeerInfo]) -> None:
        with self._changed:
            if self._closed:
                return
            before = self._clients
            self._connections = {peer.peer_id: ConnectionInfo._from_peer(peer) for peer in peers}
            self._clients = {
                peer.peer_id: ConnectedClient(self._runtime.client, peer, self._connection)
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
