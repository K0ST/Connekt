package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.TransportKind

/**
 * Full-duplex frame connection produced by a [TransportClient].
 */
interface FrameConnection {
    val transport: TransportKind

    /** Blocking read of the next complete frame; returns `null` on clean EOF. */
    fun readFrame(): Frame?

    /** Thread-safe write of a complete frame. */
    fun writeFrame(frame: Frame)

    /** Closes the underlying socket/connection immediately. */
    fun close()
}

/**
 * Pluggable Android-side transport client interface (ADB reverse, LAN WebSocket, Relay WSS, etc.).
 */
interface TransportClient {
    val kind: TransportKind

    /** Opens a new connection to the PC Hub. Throws an exception if unreachable. */
    suspend fun connect(): FrameConnection
}
