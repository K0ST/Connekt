package com.adbcom.sdk.transport

import com.adbcom.sdk.protocol.TransportKind

interface TransportClient {
    val kind: TransportKind
}
