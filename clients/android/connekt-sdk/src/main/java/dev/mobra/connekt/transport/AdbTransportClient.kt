package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.TransportKind
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.net.InetSocketAddress
import java.net.Socket

/**
 * Default ADB transport client connecting to the local `adb reverse` loopback TCP endpoint
 * (`127.0.0.1:<deviceReversePort>`). Works on all non-rooted Android 5-15 devices.
 */
class AdbTransportClient(
    private val port: Int = 19527,
    private val connectTimeoutMs: Int = 3_000,
    private val readTimeoutMs: Int = 35_000,
) : TransportClient {
    override val kind: TransportKind = TransportKind.ADB

    override suspend fun connect(): FrameConnection = withContext(Dispatchers.IO) {
        val socket = Socket()
        socket.tcpNoDelay = true
        if (readTimeoutMs > 0) {
            socket.soTimeout = readTimeoutMs
        }
        socket.connect(InetSocketAddress("127.0.0.1", port), connectTimeoutMs)
        TcpFrameConnection(socket, kind)
    }
}

internal class TcpFrameConnection(
    private val socket: Socket,
    override val transport: TransportKind,
) : FrameConnection {
    private val input = BufferedInputStream(socket.getInputStream())
    private val output = BufferedOutputStream(socket.getOutputStream())
    private val writeLock = Any()

    override fun readFrame(): Frame? = Frame.readFrom(input)

    override fun writeFrame(frame: Frame) {
        synchronized(writeLock) {
            Frame.writeTo(output, frame)
        }
    }

    override fun close() {
        runCatching { socket.close() }
    }
}
