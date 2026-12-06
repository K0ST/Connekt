package dev.mobra.connekt.demo.ui

import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.PeerInfo

internal fun deliveryTarget(selected: String, peers: List<PeerInfo>): String? = when {
    selected == Target.PC || selected == Target.ALL -> selected
    peers.any { it.peerId == selected && it.transports.isNotEmpty() } -> selected
    else -> null
}
