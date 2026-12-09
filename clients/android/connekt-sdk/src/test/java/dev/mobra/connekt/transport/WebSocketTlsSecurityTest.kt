package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.internal.HubPairing
import dev.mobra.connekt.internal.HubPairings
import kotlinx.coroutines.runBlocking
import java.nio.file.Files
import java.util.concurrent.TimeUnit
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.TransportKind
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.BufferedInputStream
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.OutputStream
import java.math.BigInteger
import java.net.InetAddress
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.Signature
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.HostnameVerifier
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLPeerUnverifiedException
import javax.net.ssl.SSLServerSocket
import javax.net.ssl.TrustManagerFactory

/**
 * Security tests for `wss://` TLS certificate hostname verification (Issue S5 / P2).
 *
 * Uses dynamically generated self-signed X.509v3 certificates with Subject Alternative Names
 * (zero external dependencies, compatible with Android API 21+ and standard JVM 17).
 */
class WebSocketTlsSecurityTest {

    @Test
    fun usbPinAuthenticatesNewAddressAndForgetClosesEstablishedSocket() = runBlocking {
        val (serverContext, _, cert) = createTlsContexts("usb-paired-hub", listOf("usb-paired-hub"), emptyList())
        val root = Files.createTempDirectory("connekt-pair-test").toFile()
        val store = HubPairings.open(root, "photos", "peer")
        val executor = Executors.newSingleThreadExecutor()
        val server = serverContext.serverSocketFactory.createServerSocket(0) as SSLServerSocket
        val url = "wss://127.0.0.1:${server.localPort}/ws"
        val pair = HubPairing("our-hub", HubPairing.sha256(cert.encoded), "ad".repeat(32), listOf(url))
        try {
            val task = executor.submit {
                server.accept().use { socket ->
                    socket.soTimeout = 4000
                    val input = BufferedInputStream(socket.getInputStream())
                    completeServerWsUpgrade(input, socket.getOutputStream())
                    assertEquals(-1, input.read())
                }
            }
            store.remember(pair)
            val conn = LanWsTransportClient(serverUrl = url, pairings = store).connect() as PairedFrameConnection
            assertEquals(pair.token, conn.pairing.token)
            assertTrue(store.forget(pair.id))
            task.get(5, TimeUnit.SECONDS)
            assertFalse(store.forget(pair.id))
            assertTrue(runCatching { LanWsTransportClient(serverUrl = url, pairings = store).connect() }.isFailure)
        } finally {
            server.close()
            executor.shutdownNow()
            root.deleteRecursively()
        }
    }

    @Test
    fun unknownCertificateFailsBeforeWebSocketUpgrade() {
        val (serverContext, _, _) = createTlsContexts("other", emptyList(), listOf("127.0.0.1"))
        val server = serverContext.serverSocketFactory.createServerSocket(0) as SSLServerSocket
        val executor = Executors.newSingleThreadExecutor()
        try {
            val task = executor.submit<Boolean> {
                server.accept().use { socket ->
                    socket.soTimeout = 4000
                    runCatching { socket.getInputStream().read() }.getOrDefault(-1) == -1
                }
            }
            assertTrue(runCatching {
                WebSocketFrameConnection.connect("wss://127.0.0.1:${server.localPort}/ws", TransportKind.LAN,
                    pinnedCertificates = setOf("11".repeat(32)))
            }.isFailure)
            assertTrue(task.get(5, TimeUnit.SECONDS))
        } finally {
            server.close()
            executor.shutdownNow()
        }
    }

    @Test
    fun wssConnectSucceedsWhenTrustedCertificateMatchesTargetHost() {
        val (serverCtx, clientCtx) = createTlsContexts(
            commonName = "127.0.0.1",
            dnsSans = listOf("localhost"),
            ipSans = listOf("127.0.0.1"),
        )
        val server = serverCtx.serverSocketFactory.createServerSocket(0) as SSLServerSocket
        val port = server.localPort
        val executor = Executors.newSingleThreadExecutor()

        val serverTask = executor.submit<Unit> {
            server.accept().use { sock ->
                val input = BufferedInputStream(sock.getInputStream())
                val output = sock.getOutputStream()
                completeServerWsUpgrade(input, output)

                val clientPayload = readMaskedClientFrame(input)
                val decoded = Frame.decode(clientPayload)
                assertEquals(FrameType.DATA, decoded.type)
                assertEquals("tls-ping", String(decoded.payload))

                val reply = Frame(type = FrameType.DATA, payload = "tls-pong".toByteArray()).encode()
                writeUnmaskedServerFrame(output, opcode = 0x2, payload = reply)
                writeUnmaskedServerFrame(output, opcode = 0x8, payload = ByteArray(0))
            }
        }

        try {
            val conn = WebSocketFrameConnection.connect(
                url = "wss://127.0.0.1:$port/ws",
                transport = TransportKind.LAN,
                sslSocketFactory = clientCtx.socketFactory,
            )
            conn.writeFrame(Frame(type = FrameType.DATA, payload = "tls-ping".toByteArray()))
            val got = conn.readFrame()
            assertNotNull(got)
            assertEquals("tls-pong", String(got!!.payload))
            assertNull(conn.readFrame())
            conn.close()
            serverTask.get()
        } finally {
            server.close()
            executor.shutdownNow()
        }
    }

    @Test
    fun wssConnectRejectsTrustedCertificateWithMismatchedHostnameBeforeUpgrade() {
        // Certificate is signed by a CA the client trusts, but issued for a DIFFERENT host!
        val (serverCtx, clientCtx) = createTlsContexts(
            commonName = "wrong.example.com",
            dnsSans = listOf("wrong.example.com"),
            ipSans = listOf("192.0.2.99"),
        )
        val server = serverCtx.serverSocketFactory.createServerSocket(0) as SSLServerSocket
        val port = server.localPort
        val executor = Executors.newSingleThreadExecutor()
        val sawHttpRequestBytes = AtomicBoolean(false)

        val serverTask = executor.submit<Unit> {
            server.accept().use { sock ->
                runCatching {
                    val b = sock.getInputStream().read()
                    if (b >= 0) sawHttpRequestBytes.set(true)
                }
            }
        }

        try {
            try {
                WebSocketFrameConnection.connect(
                    url = "wss://127.0.0.1:$port/ws",
                    transport = TransportKind.LAN,
                    sslSocketFactory = clientCtx.socketFactory,
                )
                fail("Expected SSLPeerUnverifiedException on hostname mismatch")
            } catch (_: SSLPeerUnverifiedException) {
                // expected
            }
            serverTask.get()
            assertFalse(
                "client must abort and close TLS socket before sending HTTP WebSocket Upgrade",
                sawHttpRequestBytes.get(),
            )
        } finally {
            server.close()
            executor.shutdownNow()
        }
    }

    @Test
    fun wssConnectInvokesHostnameVerifierAndAbortsWhenRejected() {
        val (serverCtx, clientCtx) = createTlsContexts(
            commonName = "127.0.0.1",
            dnsSans = listOf("localhost"),
            ipSans = listOf("127.0.0.1"),
        )
        val server = serverCtx.serverSocketFactory.createServerSocket(0) as SSLServerSocket
        val port = server.localPort
        val executor = Executors.newSingleThreadExecutor()
        val verifierCalledFor = mutableListOf<String>()

        val serverTask = executor.submit<Unit> {
            server.accept().use { sock ->
                runCatching { sock.getInputStream().read() }
            }
        }

        try {
            val rejectingVerifier = HostnameVerifier { hostname, _ ->
                verifierCalledFor.add(hostname)
                false
            }
            try {
                WebSocketFrameConnection.connect(
                    url = "wss://127.0.0.1:$port/ws",
                    transport = TransportKind.LAN,
                    sslSocketFactory = clientCtx.socketFactory,
                    hostnameVerifier = rejectingVerifier,
                )
                fail("Expected SSLPeerUnverifiedException when verifier returns false")
            } catch (_: SSLPeerUnverifiedException) {
                // expected
            }
            assertEquals(listOf("127.0.0.1"), verifierCalledFor)
            serverTask.get()
        } finally {
            server.close()
            executor.shutdownNow()
        }
    }

    @Test
    fun tlsHostnameVerifierEnforcesRfc6125DnsWildcardAndIpSanRules() {
        val dnsCert = generateSelfSignedCert(
            commonName = "cn-only.example.com",
            dnsSans = listOf("hub.example.com", "*.relay.example.com"),
            ipSans = listOf("127.0.0.1", "::1"),
        ).second

        // Exact DNS SAN match (case-insensitive & optional trailing dot).
        assertTrue(TlsHostnameVerifier.verify("hub.example.com", dnsCert))
        assertTrue(TlsHostnameVerifier.verify("HUB.EXAMPLE.COM", dnsCert))
        assertTrue(TlsHostnameVerifier.verify("hub.example.com.", dnsCert))
        assertFalse(TlsHostnameVerifier.verify("other.example.com", dnsCert))

        // Strict single-label wildcard rules.
        assertTrue(TlsHostnameVerifier.verify("us1.relay.example.com", dnsCert))
        assertFalse(TlsHostnameVerifier.verify("relay.example.com", dnsCert))
        assertFalse(TlsHostnameVerifier.verify("a.b.relay.example.com", dnsCert))

        // Invalid wildcard patterns rejected.
        assertFalse(TlsHostnameVerifier.matchDnsPattern("foo.com", "*.com"))
        assertFalse(TlsHostnameVerifier.matchDnsPattern("foo.example.com", "f*.example.com"))
        assertFalse(TlsHostnameVerifier.matchDnsPattern("a.b.example.com", "*.*.example.com"))

        // IPv4 & IPv6 SAN matching (including bracketed URI IPv6 and expanded canonical IPv6).
        assertTrue(TlsHostnameVerifier.verify("127.0.0.1", dnsCert))
        assertFalse(TlsHostnameVerifier.verify("127.0.0.2", dnsCert))
        assertTrue(TlsHostnameVerifier.verify("::1", dnsCert))
        assertTrue(TlsHostnameVerifier.verify("[::1]", dnsCert))
        assertTrue(TlsHostnameVerifier.verify("0:0:0:0:0:0:0:1", dnsCert))
        assertFalse(TlsHostnameVerifier.verify("::2", dnsCert))

        // CN-only certificate without SAN is rejected per RFC 6125.
        val cnOnlyCert = generateSelfSignedCert(
            commonName = "cn-only.example.com",
            dnsSans = emptyList(),
            ipSans = emptyList(),
        ).second
        assertFalse(TlsHostnameVerifier.verify("cn-only.example.com", cnOnlyCert))
    }

    // -------------------------------------------------------------------------
    // Minimal RFC 6455 & self-signed X.509v3 test helpers (zero external deps)
    // -------------------------------------------------------------------------

    private fun completeServerWsUpgrade(input: BufferedInputStream, output: OutputStream) {
        val reqBuf = ByteArrayOutputStream()
        var state = 0
        while (state < 4) {
            val b = input.read()
            if (b < 0) throw IllegalStateException("EOF during WS upgrade")
            reqBuf.write(b)
            state = when {
                state == 0 && b == '\r'.code -> 1
                state == 1 && b == '\n'.code -> 2
                state == 2 && b == '\r'.code -> 3
                state == 3 && b == '\n'.code -> 4
                b == '\r'.code -> 1
                else -> 0
            }
        }
        val reqText = reqBuf.toString("ISO-8859-1")
        val secKey = reqText.lines()
            .first { it.startsWith("Sec-WebSocket-Key:", ignoreCase = true) }
            .substringAfter(':')
            .trim()
        val accept = WebSocketFrameConnection.computeAcceptKey(secKey)
        val response = "HTTP/1.1 101 Switching Protocols\r\n" +
            "Upgrade: websocket\r\n" +
            "Connection: Upgrade\r\n" +
            "Sec-WebSocket-Accept: $accept\r\n\r\n"
        output.write(response.toByteArray(Charsets.US_ASCII))
        output.flush()
    }

    private fun readMaskedClientFrame(input: BufferedInputStream): ByteArray {
        val b0 = input.read()
        val b1 = input.read()
        assertTrue(b0 >= 0)
        assertEquals(0x80, b1 and 0x80)
        var len = b1 and 0x7F
        if (len == 126) len = (input.read() shl 8) or input.read()
        val mask = ByteArray(4)
        var off = 0
        while (off < 4) off += input.read(mask, off, 4 - off)
        val payload = ByteArray(len)
        off = 0
        while (off < len) off += input.read(payload, off, len - off)
        for (i in payload.indices) {
            payload[i] = (payload[i].toInt() xor mask[i and 3].toInt()).toByte()
        }
        return payload
    }

    private fun writeUnmaskedServerFrame(output: OutputStream, opcode: Int, payload: ByteArray) {
        output.write(0x80 or (opcode and 0x0F))
        if (payload.size < 126) {
            output.write(payload.size)
        } else {
            output.write(126)
            output.write((payload.size ushr 8) and 0xFF)
            output.write(payload.size and 0xFF)
        }
        output.write(payload)
        output.flush()
    }

    internal fun createTlsContexts(
        commonName: String,
        dnsSans: List<String>,
        ipSans: List<String>,
    ): Triple<SSLContext, SSLContext, X509Certificate> {
        val (keyPair, cert) = generateSelfSignedCert(commonName, dnsSans, ipSans)
        val password = "changeit".toCharArray()

        val keyStore = KeyStore.getInstance(KeyStore.getDefaultType()).apply {
            load(null, password)
            setKeyEntry("server", keyPair.private, password, arrayOf(cert))
        }
        val kmf = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply {
            init(keyStore, password)
        }
        val serverCtx = SSLContext.getInstance("TLS").apply {
            init(kmf.keyManagers, null, null)
        }

        val trustStore = KeyStore.getInstance(KeyStore.getDefaultType()).apply {
            load(null, password)
            setCertificateEntry("ca", cert)
        }
        val tmf = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm()).apply {
            init(trustStore)
        }
        val clientCtx = SSLContext.getInstance("TLS").apply {
            init(null, tmf.trustManagers, null)
        }
        return Triple(serverCtx, clientCtx, cert)
    }

    private fun generateSelfSignedCert(
        commonName: String,
        dnsSans: List<String>,
        ipSans: List<String>,
    ): Pair<java.security.KeyPair, X509Certificate> {
        val keyPair = KeyPairGenerator.getInstance("RSA").apply { initialize(2048) }.generateKeyPair()
        val now = System.currentTimeMillis()
        val notBefore = Date(now - 86_400_000L)
        val notAfter = Date(now + 7 * 86_400_000L)

        // OID 1.2.840.113549.1.1.11 (sha256WithRSAEncryption)
        val sigAlgId = derSeq(
            derOid(byteArrayOf(0x2A, 0x86.toByte(), 0x48, 0x86.toByte(), 0xF7.toByte(), 0x0D, 0x01, 0x01, 0x0B)),
            byteArrayOf(0x05, 0x00), // NULL
        )
        // Name: CN = commonName (OID 2.5.4.3)
        val name = derSeq(
            derSet(
                derSeq(
                    derOid(byteArrayOf(0x55, 0x04, 0x03)),
                    derTag(0x0C, commonName.toByteArray(Charsets.UTF_8)),
                ),
            ),
        )
        val validity = derSeq(derUtcTime(notBefore), derUtcTime(notAfter))
        val serial = derInteger(BigInteger.valueOf(now and 0x7FFF_FFFFL).max(BigInteger.ONE))
        val version = derExplicit(0, derInteger(BigInteger.valueOf(2))) // v3

        val tbsParts = mutableListOf(
            version,
            serial,
            sigAlgId,
            name,
            validity,
            name,
            keyPair.public.encoded, // SubjectPublicKeyInfo
        )

        if (dnsSans.isNotEmpty() || ipSans.isNotEmpty()) {
            val sanEntries = mutableListOf<ByteArray>()
            for (dns in dnsSans) {
                // GeneralName [2] IMPLICIT IA5String (dNSName)
                sanEntries.add(derTag(0x82, dns.toByteArray(Charsets.US_ASCII)))
            }
            for (ip in ipSans) {
                // GeneralName [7] IMPLICIT OCTET STRING (iPAddress)
                sanEntries.add(derTag(0x87, InetAddress.getByName(ip).address))
            }
            val sanExtValue = derOctetString(derSeq(*sanEntries.toTypedArray()))
            // OID 2.5.29.17 (subjectAltName)
            val sanExtension = derSeq(derOid(byteArrayOf(0x55, 0x1D, 0x11)), sanExtValue)
            tbsParts.add(derExplicit(3, derSeq(sanExtension)))
        }

        val tbsCert = derSeq(*tbsParts.toTypedArray())
        val sig = Signature.getInstance("SHA256withRSA").apply {
            initSign(keyPair.private)
            update(tbsCert)
        }.sign()

        val certDer = derSeq(tbsCert, sigAlgId, derBitString(sig))
        val cert = CertificateFactory.getInstance("X.509")
            .generateCertificate(ByteArrayInputStream(certDer)) as X509Certificate
        return keyPair to cert
    }

    private fun derTag(tag: Int, content: ByteArray): ByteArray {
        val out = ByteArrayOutputStream()
        out.write(tag)
        val len = content.size
        when {
            len < 0x80 -> out.write(len)
            len <= 0xFF -> {
                out.write(0x81)
                out.write(len)
            }
            else -> {
                out.write(0x82)
                out.write((len ushr 8) and 0xFF)
                out.write(len and 0xFF)
            }
        }
        out.write(content)
        return out.toByteArray()
    }

    private fun derSeq(vararg items: ByteArray): ByteArray {
        val body = ByteArrayOutputStream()
        for (item in items) body.write(item)
        return derTag(0x30, body.toByteArray())
    }

    private fun derSet(vararg items: ByteArray): ByteArray {
        val body = ByteArrayOutputStream()
        for (item in items) body.write(item)
        return derTag(0x31, body.toByteArray())
    }

    private fun derExplicit(tagNum: Int, inner: ByteArray): ByteArray = derTag(0xA0 or tagNum, inner)
    private fun derOid(encodedOid: ByteArray): ByteArray = derTag(0x06, encodedOid)
    private fun derOctetString(bytes: ByteArray): ByteArray = derTag(0x04, bytes)
    private fun derInteger(value: BigInteger): ByteArray = derTag(0x02, value.toByteArray())
    private fun derBitString(bytes: ByteArray): ByteArray = derTag(0x03, byteArrayOf(0x00) + bytes)
    private fun derUtcTime(date: Date): ByteArray {
        val fmt = SimpleDateFormat("yyMMddHHmmss'Z'", Locale.US).apply {
            timeZone = TimeZone.getTimeZone("UTC")
        }
        return derTag(0x17, fmt.format(date).toByteArray(Charsets.US_ASCII))
    }
}
