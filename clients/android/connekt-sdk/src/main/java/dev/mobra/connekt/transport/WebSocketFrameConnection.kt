package dev.mobra.connekt.transport

import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.TransportKind
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URI
import java.security.MessageDigest
import java.security.SecureRandom
import javax.net.ssl.SSLSocketFactory

/**
 * Minimal, zero-dependency RFC 6455 WebSocket binary connection compatible with Android API 21+
 * and standard JVM unit tests. Supports both `ws://` and `wss://` endpoints.
 */
internal class WebSocketFrameConnection private constructor(
    private val socket: Socket,
    override val transport: TransportKind,
    private val maxPayloadLen: Int,
) : FrameConnection {
    private val input = BufferedInputStream(socket.getInputStream())
    private val output = BufferedOutputStream(socket.getOutputStream())
    private val writeLock = Any()
    private val random = SecureRandom()

    override fun readFrame(): Frame? {
        var fragmentBuffer: ByteArrayOutputStream? = null

        while (true) {
            val b0 = input.read()
            if (b0 < 0) return null
            val b1 = input.read()
            if (b1 < 0) throw EOFException("Unexpected EOF in WebSocket frame header")

            val fin = (b0 and 0x80) != 0
            val opcode = b0 and 0x0F
            val masked = (b1 and 0x80) != 0
            var payloadLen = (b1 and 0x7F).toLong()

            if (payloadLen == 126L) {
                val h = readByteOrEof(input)
                val l = readByteOrEof(input)
                payloadLen = ((h shl 8) or l).toLong()
            } else if (payloadLen == 127L) {
                payloadLen = 0L
                for (i in 0 until 8) {
                    payloadLen = (payloadLen shl 8) or readByteOrEof(input).toLong()
                }
            }

            val maxAllowed = maxPayloadLen.toLong() + ProtocolConstants.FIXED_HEADER_LEN + 65_535L
            if (payloadLen < 0L || payloadLen > maxAllowed) {
                throw ConnektException(
                    ErrorCode.INTERNAL_ERROR,
                    "WebSocket frame payload too large: $payloadLen",
                )
            }

            val maskKey = if (masked) ByteArray(4).also { readFully(input, it) } else null
            val data = ByteArray(payloadLen.toInt())
            if (data.isNotEmpty()) {
                readFully(input, data)
                if (maskKey != null) {
                    for (i in data.indices) {
                        data[i] = (data[i].toInt() xor maskKey[i and 3].toInt()).toByte()
                    }
                }
            }

            when (opcode) {
                OPCODE_CLOSE -> {
                    runCatching { writeWsFrame(OPCODE_CLOSE, ByteArray(0)) }
                    return null
                }
                OPCODE_PING -> {
                    runCatching { writeWsFrame(OPCODE_PONG, data) }
                }
                OPCODE_PONG -> Unit
                OPCODE_BINARY -> {
                    if (fin && fragmentBuffer == null) {
                        return Frame.decode(data, maxPayloadLen)
                    }
                    fragmentBuffer = ByteArrayOutputStream(data.size).apply { write(data) }
                    if (fin) {
                        val merged = fragmentBuffer.toByteArray()
                        return Frame.decode(merged, maxPayloadLen)
                    }
                }
                OPCODE_CONTINUATION -> {
                    val buf = fragmentBuffer
                        ?: throw IOException("Unexpected WebSocket continuation frame")
                    buf.write(data)
                    if (fin) {
                        val merged = buf.toByteArray()
                        return Frame.decode(merged, maxPayloadLen)
                    }
                }
                else -> throw IOException("Unsupported WebSocket opcode: 0x${opcode.toString(16)}")
            }
        }
    }

    override fun writeFrame(frame: Frame) {
        val encoded = frame.encode(maxPayloadLen)
        writeWsFrame(OPCODE_BINARY, encoded)
    }

    override fun close() {
        runCatching { writeWsFrame(OPCODE_CLOSE, ByteArray(0)) }
        runCatching { socket.close() }
    }

    private fun writeWsFrame(opcode: Int, payload: ByteArray) {
        synchronized(writeLock) {
            val len = payload.size
            output.write(0x80 or (opcode and 0x0F))
            when {
                len < 126 -> output.write(0x80 or len)
                len <= 0xFFFF -> {
                    output.write(0x80 or 126)
                    output.write((len ushr 8) and 0xFF)
                    output.write(len and 0xFF)
                }
                else -> {
                    output.write(0x80 or 127)
                    val lenLong = len.toLong()
                    for (shift in 56 downTo 0 step 8) {
                        output.write(((lenLong ushr shift) and 0xFFL).toInt())
                    }
                }
            }

            val mask = ByteArray(4)
            random.nextBytes(mask)
            output.write(mask)

            val maskedPayload = ByteArray(len)
            for (i in 0 until len) {
                maskedPayload[i] = (payload[i].toInt() xor mask[i and 3].toInt()).toByte()
            }
            if (len > 0) {
                output.write(maskedPayload)
            }
            output.flush()
        }
    }

    companion object {
        private const val WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        private const val OPCODE_CONTINUATION = 0x0
        private const val OPCODE_BINARY = 0x2
        private const val OPCODE_CLOSE = 0x8
        private const val OPCODE_PING = 0x9
        private const val OPCODE_PONG = 0xA

        /**
         * Opens a TCP (or TLS for `wss://`) socket, performs the RFC 6455 HTTP Upgrade handshake,
         * and returns a ready [WebSocketFrameConnection].
         */
        fun connect(
            url: String,
            transport: TransportKind,
            connectTimeoutMs: Int = 3_000,
            readTimeoutMs: Int = 35_000,
            maxPayloadLen: Int = ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN,
        ): WebSocketFrameConnection {
            val uri = URI(url)
            val scheme = uri.scheme?.lowercase()
                ?: throw IllegalArgumentException("Missing scheme in WebSocket URL: $url")
            val isTls = when (scheme) {
                "ws" -> false
                "wss" -> true
                else -> throw IllegalArgumentException("Unsupported WebSocket scheme: $scheme")
            }

            val host = uri.host ?: throw IllegalArgumentException("Missing host in URL: $url")
            val port = if (uri.port > 0) uri.port else if (isTls) 443 else 80
            val rawPath = uri.rawPath?.takeIf { it.isNotEmpty() } ?: "/"
            val target = if (uri.rawQuery != null) "$rawPath?${uri.rawQuery}" else rawPath
            val hostHeader = if ((isTls && port == 443) || (!isTls && port == 80)) {
                host
            } else {
                "$host:$port"
            }

            val socket: Socket = if (isTls) {
                val base = Socket()
                base.tcpNoDelay = true
                if (readTimeoutMs > 0) base.soTimeout = readTimeoutMs
                base.connect(InetSocketAddress(host, port), connectTimeoutMs)
                (SSLSocketFactory.getDefault() as SSLSocketFactory)
                    .createSocket(base, host, port, true)
            } else {
                Socket().apply {
                    tcpNoDelay = true
                    if (readTimeoutMs > 0) soTimeout = readTimeoutMs
                    connect(InetSocketAddress(host, port), connectTimeoutMs)
                }
            }

            try {
                performClientHandshake(socket, hostHeader, target)
                return WebSocketFrameConnection(socket, transport, maxPayloadLen)
            } catch (e: Exception) {
                runCatching { socket.close() }
                throw e
            }
        }

        private fun performClientHandshake(socket: Socket, hostHeader: String, path: String) {
            val nonce = ByteArray(16).also { SecureRandom().nextBytes(it) }
            val secKey = encodeBase64(nonce)

            val request = buildString {
                append("GET ").append(path).append(" HTTP/1.1\r\n")
                append("Host: ").append(hostHeader).append("\r\n")
                append("Upgrade: websocket\r\n")
                append("Connection: Upgrade\r\n")
                append("Sec-WebSocket-Key: ").append(secKey).append("\r\n")
                append("Sec-WebSocket-Version: 13\r\n")
                append("\r\n")
            }

            val out = socket.getOutputStream()
            out.write(request.toByteArray(Charsets.US_ASCII))
            out.flush()

            val headerBytes = readHttpHeaderBlock(socket.getInputStream())
            val headerText = headerBytes.toString(Charsets.ISO_8859_1)
            val lines = headerText.split("\r\n")
            val statusLine = lines.firstOrNull().orEmpty()
            if (!statusLine.startsWith("HTTP/1.1 101")) {
                throw IOException("WebSocket upgrade failed: $statusLine")
            }

            var acceptHeader: String? = null
            for (line in lines.drop(1)) {
                val idx = line.indexOf(':')
                if (idx > 0) {
                    val name = line.substring(0, idx).trim()
                    if (name.equals("Sec-WebSocket-Accept", ignoreCase = true)) {
                        acceptHeader = line.substring(idx + 1).trim()
                    }
                }
            }

            val expectedAccept = computeAcceptKey(secKey)
            if (acceptHeader != expectedAccept) {
                throw IOException(
                    "Invalid Sec-WebSocket-Accept header: got=$acceptHeader expected=$expectedAccept",
                )
            }
        }

        internal fun computeAcceptKey(secKey: String): String {
            val sha1 = MessageDigest.getInstance("SHA-1")
            val digest = sha1.digest((secKey + WS_GUID).toByteArray(Charsets.US_ASCII))
            return encodeBase64(digest)
        }

        /**
         * Pure RFC 4648 Base64 encoder that works identically on Android API 21+ and JVM tests.
         */
        internal fun encodeBase64(input: ByteArray): String {
            val alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
            val out = StringBuilder(((input.size + 2) / 3) * 4)
            var i = 0
            while (i < input.size) {
                val b0 = input[i++].toInt() and 0xFF
                val hasB1 = i < input.size
                val b1 = if (hasB1) input[i++].toInt() and 0xFF else 0
                val hasB2 = i < input.size
                val b2 = if (hasB2) input[i++].toInt() and 0xFF else 0

                val triple = (b0 shl 16) or (b1 shl 8) or b2
                out.append(alphabet[(triple ushr 18) and 0x3F])
                out.append(alphabet[(triple ushr 12) and 0x3F])
                out.append(if (hasB1) alphabet[(triple ushr 6) and 0x3F] else '=')
                out.append(if (hasB2) alphabet[triple and 0x3F] else '=')
            }
            return out.toString()
        }

        private fun readHttpHeaderBlock(input: InputStream): ByteArray {
            val buf = ByteArrayOutputStream(256)
            var state = 0
            while (buf.size() < 16_384) {
                val b = input.read()
                if (b < 0) throw EOFException("EOF during WebSocket HTTP upgrade handshake")
                buf.write(b)
                state = when {
                    state == 0 && b == '\r'.code -> 1
                    state == 1 && b == '\n'.code -> 2
                    state == 2 && b == '\r'.code -> 3
                    state == 3 && b == '\n'.code -> return buf.toByteArray()
                    b == '\r'.code -> 1
                    else -> 0
                }
            }
            throw IOException("WebSocket HTTP upgrade response headers exceeded 16KB limit")
        }

        private fun readByteOrEof(input: InputStream): Int {
            val v = input.read()
            if (v < 0) throw EOFException("Unexpected EOF in WebSocket stream")
            return v
        }

        private fun readFully(input: InputStream, target: ByteArray) {
            var offset = 0
            while (offset < target.size) {
                val n = input.read(target, offset, target.size - offset)
                if (n < 0) throw EOFException("Unexpected EOF reading WebSocket payload")
                offset += n
            }
        }
    }
}
