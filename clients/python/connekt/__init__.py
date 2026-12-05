"""Zero-dependency Python client SDK for connekt-daemon."""

from .client import (
    ConnektChannel,
    ConnektClient,
    ConnektError,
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

__version__ = "0.1.0"

__all__ = [
    "__version__",
    "ConnektChannel",
    "ConnektClient",
    "ConnektError",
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
