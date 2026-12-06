package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.TransportKind
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.Closeable
import java.io.InputStream
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Full-duplex frame connection produced by an internal [FrameTransportClient].
 */
internal interface FrameConnection {
    val transport: TransportKind

    /** Blocking read of the next complete frame; returns `null` on clean EOF. */
    fun readFrame(): Frame?

    /** Thread-safe write of a complete frame. */
    fun writeFrame(frame: Frame)

    /** Closes the underlying socket/connection immediately. */
    fun close()
}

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

/**
 * Internal interface for transports that handle frame boundaries themselves.
 */
internal interface FrameTransportClient : TransportClient {
    /** Opens a new connection to the PC Hub. Throws an exception if unreachable. */
    suspend fun connect(): FrameConnection
}

internal fun TransportClient.asFrameTransport(): FrameTransportClient = when (this) {
    is FrameTransportClient -> this
    is StreamTransportClient -> object : FrameTransportClient {
        override val kind = this@asFrameTransport.kind
        override suspend fun connect(): FrameConnection {
            val connection = this@asFrameTransport.connect()
            try {
                return StreamFrameConnection(connection, kind)
            } catch (t: Throwable) {
                runCatching { connection.close() }
                throw t
            }
        }
    }
    else -> throw IllegalArgumentException("Custom transports must implement StreamTransportClient")
}

private class StreamFrameConnection(
    private val connection: StreamConnection,
    override val transport: TransportKind,
) : FrameConnection {
    private val input = BufferedInputStream(connection.input)
    private val output = BufferedOutputStream(connection.output)
    private val writeLock = Any()
    private val closed = AtomicBoolean(false)

    override fun readFrame(): Frame? = Frame.readFrom(input)

    override fun writeFrame(frame: Frame) {
        synchronized(writeLock) {
            Frame.writeTo(output, frame)
        }
    }

    override fun close() {
        if (closed.compareAndSet(false, true)) runCatching { connection.close() }
    }
}
