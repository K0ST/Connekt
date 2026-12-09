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
    /**
     * Optional physical resource group label for multipath scheduling (for example, `"radio-a"`).
     *
     * When non-null, must be 1-64 ASCII characters matching `[A-Za-z0-9._-]`.
     * Valid values are mapped to `"custom:<physicalGroup>"` so they never collide with built-in
     * groups (`"usb"`, `"lan"`, `"relay"`). When `null`, the transport falls back to the default
     * group for its [kind].
     */
    val physicalGroup: String? get() = null

    suspend fun connect(): StreamConnection
}

/** [close] must promptly unblock pending reads and writes, including during the handshake. */
interface StreamConnection : Closeable {
    val input: InputStream
    val output: OutputStream
}
