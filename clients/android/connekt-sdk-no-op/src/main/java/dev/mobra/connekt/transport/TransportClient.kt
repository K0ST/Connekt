package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.TransportKind
import java.io.Closeable
import java.io.InputStream
import java.io.OutputStream

/** Use [StreamTransportClient] to supply a custom transport. */
interface TransportClient {
    val kind: TransportKind
}

/** Opens a fresh, ordered byte stream on each connection attempt. The SDK handles framing. */
interface StreamTransportClient : TransportClient {
    suspend fun connect(): StreamConnection
}

/** [close] must promptly unblock pending reads and writes, including during the handshake. */
interface StreamConnection : Closeable {
    val input: InputStream
    val output: OutputStream
}
