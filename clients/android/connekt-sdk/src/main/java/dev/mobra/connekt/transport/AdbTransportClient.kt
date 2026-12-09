package dev.mobra.connekt.transport

import android.net.LocalSocket
import android.net.LocalSocketAddress
import dev.mobra.connekt.protocol.TransportKind
import java.io.IOException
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
    private val tryPairingSocket: Boolean = true,
) : FrameTransportClient {
    override val kind: TransportKind = TransportKind.ADB

    override suspend fun connect(): FrameConnection = withContext(Dispatchers.IO) {
        if (tryPairingSocket) {
            // TCP does not identify its local listener. Only a kernel-verified adbd socket can enroll a Hub.
            try {
                return@withContext connectAdbd()
            } catch (_: Exception) {
                // Older adbd/Hub implementations may support only the ordinary data bridge.
            }
        }
        val socket = Socket()
        try {
            socket.tcpNoDelay = true
            if (readTimeoutMs > 0) socket.soTimeout = readTimeoutMs
            socket.connect(InetSocketAddress("127.0.0.1", port), connectTimeoutMs)
            val stream = object : StreamConnection {
                override val input = socket.getInputStream()
                override val output = socket.getOutputStream()
                override fun close() = socket.close()
            }
            StreamFrameConnection(stream, kind)
        } catch (t: Throwable) {
            runCatching { socket.close() }
            throw t
        }
    }

    private fun connectAdbd(): FrameConnection {
        val socket = LocalSocket()
        try {
            socket.connect(LocalSocketAddress("connekt.usb.$port", LocalSocketAddress.Namespace.ABSTRACT))
            val uid = socket.peerCredentials.uid
            if (uid != 0 && uid != 2000) throw IOException("USB bridge is not owned by adbd")
            if (readTimeoutMs > 0) socket.soTimeout = readTimeoutMs
            val stream = object : StreamConnection {
                override val input = socket.inputStream
                override val output = socket.outputStream
                override fun close() {
                    // A blocked LocalSocket read can retain the underlying FD across close().
                    // Shut down both directions so adbd promptly forwards EOF to the Hub.
                    runCatching { socket.shutdownOutput() }
                    runCatching { socket.shutdownInput() }
                    socket.close()
                }
            }
            return StreamFrameConnection(stream, kind, builtInUsb = true)
        } catch (e: Throwable) {
            runCatching { socket.close() }
            throw e
        }
    }
}
