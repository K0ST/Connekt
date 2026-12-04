"""Zero-dependency Python client SDK for adbcom-daemon."""

from .client import (
    AdbcomChannel,
    AdbcomClient,
    AdbcomError,
    InboundStream,
    IncomingMessage,
    IncomingRequest,
    OutboundStream,
    Payload,
    PeerInfo,
    Subscription,
    Target,
    TargetInput,
)
from .sidecar import ManagedDaemon, spawn_daemon

__all__ = [
    "AdbcomChannel",
    "AdbcomClient",
    "AdbcomError",
    "InboundStream",
    "IncomingMessage",
    "IncomingRequest",
    "ManagedDaemon",
    "OutboundStream",
    "Payload",
    "PeerInfo",
    "Subscription",
    "Target",
    "TargetInput",
    "spawn_daemon",
]
