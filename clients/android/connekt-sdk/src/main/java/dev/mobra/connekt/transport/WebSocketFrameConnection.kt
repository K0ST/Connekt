package dev.mobra.connekt.transport

import dev.mobra.connekt.internal.HubPairing
import android.os.Build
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
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URI
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.cert.X509Certificate
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.HostnameVerifier
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLPeerUnverifiedException
import javax.net.ssl.SSLSession
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.X509TrustManager
import java.security.cert.CertificateException

/**
 * Minimal, zero-dependency RFC 6455 WebSocket binary connection compatible with Android API 21+
 * and standard JVM unit tests. Supports both `ws://` and `wss://` endpoints.
 */
internal class WebSocketFrameConnection internal constructor(
    private val socket: Socket,
    override val transport: TransportKind,
    private val maxPayloadLen: Int = ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN,
    override val url: String = "",
    val verifiedPin: String? = null,
) : FrameConnection {
    private val input = BufferedInputStream(socket.getInputStream())
    private val output = BufferedOutputStream(socket.getOutputStream())
    private val writeLock = Any()
    private val closed = AtomicBoolean(false)
    private val random = SecureRandom()

    override fun readFrame(): Frame? {
        var fragmentBuffer: ByteArrayOutputStream? = null
        val maxMessageSize = maxPayloadLen.toLong() + ProtocolConstants.FIXED_HEADER_LEN +
            ProtocolConstants.SEQ_FIELD_LEN + ProtocolConstants.MAX_HEADER_LEN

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

            // Control frames can occur between fragments and do not count towards the message.
            val remaining = when (opcode) {
                OPCODE_BINARY -> {
                    if (fragmentBuffer != null) throw IOException("Expected WebSocket continuation frame")
                    maxMessageSize
                }
                OPCODE_CONTINUATION -> maxMessageSize - (fragmentBuffer?.size()
                    ?: throw IOException("Unexpected WebSocket continuation frame"))
                OPCODE_PING, OPCODE_PONG, OPCODE_CLOSE -> 125L
                else -> throw IOException("Unsupported WebSocket opcode: 0x${opcode.toString(16)}")
            }
            if (payloadLen < 0L || payloadLen > remaining) {
                close()
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "WebSocket message exceeds size limit")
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
                    if (fin) return Frame.decode(data, maxPayloadLen)
                    fragmentBuffer = ByteArrayOutputStream(data.size).apply { write(data) }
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

    /** Sends an RFC 6455 UTF-8 text message (used by the `/pair` JSON wireless pairing handshake). */
    fun writeText(text: String) {
        writeWsFrame(OPCODE_TEXT, text.toByteArray(Charsets.UTF_8))
    }

    /** Sends a WebSocket Ping keepalive frame. */
    fun writePing(data: ByteArray = ByteArray(0)) {
        writeWsFrame(OPCODE_PING, data.copyOf())
    }

    /** Reads the next UTF-8 text message (handling control frames and fragmentation). */
    fun readText(maxBytes: Int = 16 * 1024): String? {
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

            val remaining = when (opcode) {
                OPCODE_TEXT -> {
                    if (fragmentBuffer != null) throw IOException("Expected WebSocket continuation frame")
                    maxBytes.toLong()
                }
                OPCODE_CONTINUATION -> maxBytes.toLong() - (fragmentBuffer?.size()
                    ?: throw IOException("Unexpected WebSocket continuation frame"))
                OPCODE_PING, OPCODE_PONG, OPCODE_CLOSE -> 125L
                else -> throw IOException("Unsupported WebSocket opcode in text stream: 0x${opcode.toString(16)}")
            }
            if (payloadLen < 0L || payloadLen > remaining) {
                close()
                throw IOException("WebSocket text message exceeds limit")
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
                OPCODE_PING -> runCatching { writeWsFrame(OPCODE_PONG, data) }
                OPCODE_PONG -> Unit
                OPCODE_TEXT -> {
                    if (fin) return String(data, Charsets.UTF_8)
                    fragmentBuffer = ByteArrayOutputStream(data.size).apply { write(data) }
                }
                OPCODE_CONTINUATION -> {
                    val buf = fragmentBuffer
                        ?: throw IOException("Unexpected WebSocket continuation frame")
                    buf.write(data)
                    if (fin) return String(buf.toByteArray(), Charsets.UTF_8)
                }
            }
        }
    }

    override fun close() {
        // Tear down the underlying socket immediately without acquiring writeLock so a stalled
        // writeFrame() is unblocked right away instead of deadlocking stop()/disconnect.
        if (closed.compareAndSet(false, true)) {
            runCatching { socket.close() }
        }
    }

    private fun writeWsFrame(opcode: Int, payload: ByteArray) {
        if (closed.get()) throw IOException("WebSocket connection closed")
        synchronized(writeLock) {
            if (closed.get()) throw IOException("WebSocket connection closed")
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

            // This is a fresh encoding or a consumed control frame, never the replay buffer.
            for (i in payload.indices) {
                payload[i] = (payload[i].toInt() xor mask[i and 3].toInt()).toByte()
            }
            if (len > 0) output.write(payload)
            output.flush()
        }
    }

    companion object {
        private const val WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        private const val OPCODE_CONTINUATION = 0x0
        private const val OPCODE_TEXT = 0x1
        private const val OPCODE_BINARY = 0x2
        private const val OPCODE_CLOSE = 0x8
        private const val OPCODE_PING = 0x9
        private const val OPCODE_PONG = 0xA

        internal class HttpUpgradeException(val statusCode: Int, val statusLine: String) :
            IOException("WebSocket upgrade failed: $statusLine")

        /**
         * Opens a TCP (or TLS for `wss://`) socket, performs TLS certificate hostname verification
         * (Android API 21+ compatible) followed by the RFC 6455 HTTP Upgrade handshake, and
         * returns a ready [WebSocketFrameConnection].
         */
        fun connect(
            url: String,
            transport: TransportKind,
            connectTimeoutMs: Int = 3_000,
            readTimeoutMs: Int = 35_000,
            maxPayloadLen: Int = ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN,
            sslSocketFactory: SSLSocketFactory? = null,
            hostnameVerifier: HostnameVerifier? = null,
            pinnedCertificates: Set<String>? = null,
            capturePeerCertificate: Boolean = false,
        ): WebSocketFrameConnection {
            val uri = URI(url)
            val scheme = uri.scheme?.lowercase(Locale.US)
                ?: throw IllegalArgumentException("Missing scheme in WebSocket URL: $url")
            val isTls = when (scheme) {
                "ws" -> false
                "wss" -> true
                else -> throw IllegalArgumentException("Unsupported WebSocket scheme: $scheme")
            }

            require(pinnedCertificates == null || (isTls && pinnedCertificates.isNotEmpty()))
            require(!capturePeerCertificate || (isTls && pinnedCertificates == null))
            var verifiedPin: String? = null
            val host = uri.host ?: throw IllegalArgumentException("Missing host in URL: $url")
            val connectHost = stripIpv6Brackets(host)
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
                val sslSocket = try {
                    base.tcpNoDelay = true
                    if (readTimeoutMs > 0) base.soTimeout = readTimeoutMs
                    base.connect(InetSocketAddress(connectHost, port), connectTimeoutMs)
                    val factory = when {
                        pinnedCertificates != null -> pinnedFactory(pinnedCertificates)
                        capturePeerCertificate -> capturingFactory()
                        sslSocketFactory != null -> sslSocketFactory
                        else -> SSLSocketFactory.getDefault() as SSLSocketFactory
                    }
                    val wrapped = factory.createSocket(base, connectHost, port, true)
                    wrapped as? SSLSocket
                        ?: throw SSLPeerUnverifiedException("Expected SSLSocket for wss:// connection")
                } catch (e: Throwable) {
                    runCatching { base.close() }
                    throw e
                }
                try {
                    if (pinnedCertificates == null && !capturePeerCertificate && Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                        val params = sslSocket.sslParameters
                        params.endpointIdentificationAlgorithm = "HTTPS"
                        sslSocket.sslParameters = params
                    }
                    sslSocket.startHandshake()
                    if (pinnedCertificates != null) {
                        val leaf = sslSocket.session.peerCertificates.first()
                        verifiedPin = HubPairing.sha256(leaf.encoded)
                        if (verifiedPin !in pinnedCertificates) throw SSLPeerUnverifiedException("Unpaired Hub certificate")
                    } else if (capturePeerCertificate) {
                        val leaf = sslSocket.session.peerCertificates.firstOrNull()
                            ?: throw SSLPeerUnverifiedException("Missing Hub TLS certificate")
                        verifiedPin = HubPairing.sha256(leaf.encoded)
                    } else if (!verifyTlsHostname(connectHost, sslSocket.session, hostnameVerifier)) {
                        throw SSLPeerUnverifiedException(
                            "TLS certificate hostname verification failed for host '$connectHost'",
                        )
                    }
                } catch (e: Throwable) {
                    runCatching { sslSocket.close() }
                    throw e
                }
                sslSocket
            } else {
                val plain = Socket()
                try {
                    plain.tcpNoDelay = true
                    if (readTimeoutMs > 0) plain.soTimeout = readTimeoutMs
                    plain.connect(InetSocketAddress(connectHost, port), connectTimeoutMs)
                } catch (e: Throwable) {
                    runCatching { plain.close() }
                    throw e
                }
                plain
            }

            try {
                performClientHandshake(socket, hostHeader, target)
                return WebSocketFrameConnection(socket, transport, maxPayloadLen, url, verifiedPin)
            } catch (e: Throwable) {
                runCatching { socket.close() }
                throw e
            }
        }

        // The USB-provisioned identity remains valid when DHCP changes the Hub's address.
        private fun pinnedFactory(pins: Set<String>): SSLSocketFactory {
            val trust = object : X509TrustManager {
                override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
                override fun checkClientTrusted(chain: Array<X509Certificate>, authType: String) {
                    throw CertificateException("Client certificates are not supported")
                }
                override fun checkServerTrusted(chain: Array<X509Certificate>, authType: String) {
                    val leaf = chain.firstOrNull() ?: throw CertificateException("Missing Hub certificate")
                    if (HubPairing.sha256(leaf.encoded) !in pins) throw CertificateException("Unpaired Hub certificate")
                }
            }
            return SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }.socketFactory
        }

        // Used exclusively for unpinned `/pair` handshakes where CPace-X25519 or commit-reveal SAS
        // cryptographically authenticates the captured leaf certificate SHA-256.
        private fun capturingFactory(): SSLSocketFactory {
            val trust = object : X509TrustManager {
                override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
                override fun checkClientTrusted(chain: Array<X509Certificate>, authType: String) {
                    throw CertificateException("Client certificates are not supported")
                }
                override fun checkServerTrusted(chain: Array<X509Certificate>, authType: String) {
                    if (chain.isEmpty()) throw CertificateException("Missing Hub certificate")
                }
            }
            return SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }.socketFactory
        }

        private fun verifyTlsHostname(
            host: String,
            session: SSLSession,
            customVerifier: HostnameVerifier?,
        ): Boolean {
            if (customVerifier != null) {
                return customVerifier.verify(host, session)
            }
            // On Android API 21+, HttpsURLConnection.getDefaultHostnameVerifier() returns the
            // platform OkHostnameVerifier. On plain OpenJDK JVM unit tests, OpenJDK's built-in
            // DefaultHostnameVerifier unconditionally returns false, so delegate to our
            // RFC 6125/2818 X.509 SAN verifier.
            val platformVerifier = HttpsURLConnection.getDefaultHostnameVerifier()
            return if (platformVerifier.javaClass.name == "javax.net.ssl.HttpsURLConnection\$DefaultHostnameVerifier") {
                TlsHostnameVerifier.verify(host, session)
            } else {
                platformVerifier.verify(host, session)
            }
        }

        private fun stripIpv6Brackets(host: String): String {
            return if (host.startsWith("[") && host.endsWith("]") && host.length > 2) {
                host.substring(1, host.length - 1)
            } else {
                host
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
                val code = statusLine.split(' ').getOrNull(1)?.toIntOrNull() ?: 0
                throw HttpUpgradeException(code, statusLine)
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

/**
 * RFC 6125 / RFC 2818 X.509 SAN hostname verifier (API 21+ compatible, zero external dependencies).
 *
 * Matches IPv4/IPv6 literals against IP SAN entries (type 7) using canonical address bytes and
 * matches DNS hostnames against DNS SAN entries (type 2) with strict single-label wildcard rules.
 */
internal object TlsHostnameVerifier {
    private const val ALT_DNS_NAME = 2
    private const val ALT_IPA_NAME = 7
    private val IPV4_PATTERN = Regex("^\\d{1,3}(\\.\\d{1,3}){3}$")
    private val IPV6_CHARS_PATTERN = Regex("^[0-9a-fA-F:.]+$")

    internal fun verify(hostname: String, session: SSLSession): Boolean {
        val certs = runCatching { session.peerCertificates }.getOrNull() ?: return false
        val leaf = certs.firstOrNull() as? X509Certificate ?: return false
        return verify(hostname, leaf)
    }

    internal fun verify(hostname: String, certificate: X509Certificate): Boolean {
        val normalized = normalizeHost(hostname)
        if (normalized.isEmpty()) return false
        return if (isIpLiteral(normalized)) {
            verifyIpAddress(normalized, certificate)
        } else {
            verifyDnsHostname(normalized, certificate)
        }
    }

    private fun normalizeHost(raw: String): String {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return ""
        val unbracketed = if (trimmed.startsWith("[") && trimmed.endsWith("]") && trimmed.length > 2) {
            trimmed.substring(1, trimmed.length - 1)
        } else {
            trimmed
        }
        if (unbracketed.any { it.isWhitespace() || it.code < 0x20 || it.code == 0x7F }) return ""
        return unbracketed
    }

    private fun isIpLiteral(host: String): Boolean {
        if (IPV4_PATTERN.matches(host)) {
            return host.split('.').all { part ->
                val v = part.toIntOrNull()
                v != null && v in 0..255
            }
        }
        return host.contains(':') && IPV6_CHARS_PATTERN.matches(host)
    }

    private fun parseIpLiteralBytes(literal: String): ByteArray? {
        val normalized = normalizeHost(literal)
        if (!isIpLiteral(normalized)) return null
        return runCatching { InetAddress.getByName(normalized).address }.getOrNull()
    }

    private fun verifyIpAddress(ipAddress: String, certificate: X509Certificate): Boolean {
        val expected = parseIpLiteralBytes(ipAddress) ?: return false
        val sans = runCatching { certificate.subjectAlternativeNames }.getOrNull() ?: return false
        for (entry in sans) {
            if (entry.size < 2) continue
            val type = entry[0] as? Int ?: continue
            if (type != ALT_IPA_NAME) continue
            val sanValue = entry[1] as? String ?: continue
            val sanBytes = parseIpLiteralBytes(sanValue) ?: continue
            if (expected.contentEquals(sanBytes)) return true
        }
        return false
    }

    private fun verifyDnsHostname(hostname: String, certificate: X509Certificate): Boolean {
        val normalizedHost = canonicalizeDnsName(hostname) ?: return false
        val sans = runCatching { certificate.subjectAlternativeNames }.getOrNull() ?: return false
        for (entry in sans) {
            if (entry.size < 2) continue
            val type = entry[0] as? Int ?: continue
            if (type != ALT_DNS_NAME) continue
            val pattern = entry[1] as? String ?: continue
            if (matchDnsPattern(normalizedHost, pattern)) return true
        }
        return false
    }

    private fun canonicalizeDnsName(raw: String): String? {
        var name = raw.lowercase(Locale.US)
        if (name.endsWith(".")) {
            name = name.dropLast(1)
        }
        if (name.isEmpty() || name.startsWith(".") || name.contains("..")) return null
        if (name.any { it.isWhitespace() || it.code < 0x20 || it.code == 0x7F }) return null
        return name
    }

    internal fun matchDnsPattern(canonicalHost: String, rawPattern: String): Boolean {
        val pattern = canonicalizeDnsName(rawPattern) ?: return false
        if (!pattern.contains('*')) {
            return canonicalHost == pattern
        }
        // RFC 6125 Section 6.4.3: wildcard must be the entire leftmost label ("*.domain.tld"),
        // with no other wildcards and at least two remaining labels.
        if (!pattern.startsWith("*.")) return false
        val suffix = pattern.substring(1) // ".domain.tld"
        if (suffix.contains('*')) return false
        if (suffix.indexOf('.', startIndex = 1) == -1) return false // reject "*.tld"
        if (canonicalHost.length <= suffix.length) return false
        if (!canonicalHost.endsWith(suffix)) return false
        val prefixEnd = canonicalHost.length - suffix.length
        // Single-label wildcard match only: reject "a.b.domain.tld" for "*.domain.tld".
        if (canonicalHost.indexOf('.', startIndex = 0) in 0 until prefixEnd) return false
        return true
    }
}
