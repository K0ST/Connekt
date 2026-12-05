package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.TransportKind

interface TransportClient {
    val kind: TransportKind
}
