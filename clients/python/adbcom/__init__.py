"""Zero-dependency Python client SDK for adbcom-daemon."""

from .client import (
    AdbcomChannel,
    AdbcomClient,
    AdbcomError,
    IncomingMessage,
    IncomingRequest,
    PeerInfo,
    Subscription,
)
from .sidecar import ManagedDaemon, spawn_daemon

__all__ = [
    "AdbcomChannel",
    "AdbcomClient",
    "AdbcomError",
    "IncomingMessage",
    "IncomingRequest",
    "ManagedDaemon",
    "PeerInfo",
    "Subscription",
    "spawn_daemon",
]
