package com.connekt.sdk.transport

import com.connekt.sdk.protocol.TransportKind

interface TransportClient {
    val kind: TransportKind
}
