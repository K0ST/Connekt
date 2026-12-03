"""Zero-dependency Python client SDK for adbcom-daemon."""

from .client import (
    AdbcomChannel,
    AdbcomClient,
    AdbcomError,
    IncomingMessage,
    IncomingRequest,
    Payload,
    PeerInfo,
    Subscription,
    Target,
)
from .sidecar import ManagedDaemon, spawn_daemon

__all__ = [
    "AdbcomChannel",
    "AdbcomClient",
    "AdbcomError",
    "IncomingMessage",
    "IncomingRequest",
    "ManagedDaemon",
    "Payload",
    "PeerInfo",
    "Subscription",
    "Target",
    "spawn_daemon",
]
