package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.TransportKind
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.net.InetSocketAddress
import java.net.Socket

/**
 * Default ADB transport client connecting to the local `adb reverse` loopback TCP endpoint
 * (`127.0.0.1:<deviceReversePort>`). Works on all non-rooted Android 5-15 devices.
 */
internal class AdbTransportClient(
    private val port: Int = 19527,
    private val connectTimeoutMs: Int = 3_000,
    private val readTimeoutMs: Int = 35_000,
) : StreamTransportClient {
    override val kind: TransportKind = TransportKind.ADB

    override suspend fun connect(): StreamConnection = withContext(Dispatchers.IO) {
        val socket = Socket()
        try {
            socket.tcpNoDelay = true
            if (readTimeoutMs > 0) socket.soTimeout = readTimeoutMs
            socket.connect(InetSocketAddress("127.0.0.1", port), connectTimeoutMs)
            object : StreamConnection {
                override val input = socket.getInputStream()
                override val output = socket.getOutputStream()
                override fun close() = socket.close()
            }
        } catch (t: Throwable) {
            runCatching { socket.close() }
            throw t
        }
    }
}
