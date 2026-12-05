package dev.mobra.connekt

import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.DiscoveredHub
import dev.mobra.connekt.transport.WebSocketFrameConnection
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.OutputStream
import java.net.ServerSocket
import java.util.concurrent.Executors

class WebSocketTransportTest {
    @Test
    fun base64AndRfc6455AcceptKeyMatchSpecVector() {
        // RFC 6455 Section 1.3 official test vector.
        val key = "dGhlIHNhbXBsZSBub25jZQ=="
        val accept = WebSocketFrameConnection.computeAcceptKey(key)
        assertEquals("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", accept)
    }

    @Test
    fun parsesValidAndRejectsInvalidUdpDiscoveryBeacons() {
        val valid = DiscoveredHub.parseBeacon(
            """{"magic":"connekt","version":1,"ws_port":9527,"hub_name":"DevMac"}""",
            "192.168.1.42",
        )
        assertNotNull(valid)
        assertEquals("ws://192.168.1.42:9527/ws", valid!!.toWsUrl())
        assertEquals("DevMac", valid.hubName)

        assertNull(DiscoveredHub.parseBeacon("""{"magic":"other","version":1,"ws_port":9527}""", "1.2.3.4"))
        assertNull(DiscoveredHub.parseBeacon("""{"magic":"connekt","version":99,"ws_port":9527}""", "1.2.3.4"))
        assertNull(DiscoveredHub.parseBeacon("""{"magic":"connekt","version":1,"ws_port":0}""", "1.2.3.4"))
        assertNull(DiscoveredHub.parseBeacon("not-json", "1.2.3.4"))
    }

    @Test
    fun rfc6455ClientHandshakeMediumBinaryFragmentationPingPongAndClose() {
        val server = ServerSocket(0)
        val port = server.localPort
        val executor = Executors.newSingleThreadExecutor()

        val serverTask = executor.submit<Unit> {
            server.accept().use { sock ->
                val input = BufferedInputStream(sock.getInputStream())
                val output = sock.getOutputStream()

                // 1. Read HTTP upgrade request and extract Sec-WebSocket-Key.
                val reqBuf = ByteArrayOutputStream()
                var state = 0
                while (state < 4) {
                    val b = input.read()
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

                // 2. Read client-sent masked binary frame (>126 bytes to exercise 16-bit extended length).
                val clientPayload = readMaskedClientFrame(input)
                val decoded = Frame.decode(clientPayload)
                assertEquals(FrameType.DATA, decoded.type)
                assertEquals(512, decoded.payload.size)

                // 3. Send server Ping -> verify client automatically replies Pong.
                writeUnmaskedServerFrame(output, fin = true, opcode = 0x9, payload = "hi".toByteArray())
                val pongPayload = readMaskedClientFrame(input)
                assertArrayEquals("hi".toByteArray(), pongPayload)

                // 4. Send a fragmented binary response (2 fragments) back to client.
                val respBytes = Frame(
                    type = FrameType.RESP,
                    reqId = 99,
                    payload = "fragmented-ok".toByteArray(),
                ).encode()
                val mid = respBytes.size / 2
                writeUnmaskedServerFrame(output, fin = false, opcode = 0x2, payload = respBytes.copyOfRange(0, mid))
                writeUnmaskedServerFrame(output, fin = true, opcode = 0x0, payload = respBytes.copyOfRange(mid, respBytes.size))

                // 5. Send Close frame.
                writeUnmaskedServerFrame(output, fin = true, opcode = 0x8, payload = ByteArray(0))
            }
        }

        try {
            val conn = WebSocketFrameConnection.connect(
                url = "ws://127.0.0.1:$port/ws",
                transport = TransportKind.LAN,
            )
            val bigPayload = ByteArray(512) { (it % 251).toByte() }
            conn.writeFrame(Frame(type = FrameType.DATA, payload = bigPayload))

            val received = conn.readFrame()
            assertNotNull(received)
            assertEquals(FrameType.RESP, received!!.type)
            assertEquals(99, received.reqId)
            assertEquals("fragmented-ok", received.payload.toString(Charsets.UTF_8))

            // Next read observes server Close as clean EOF (`null`).
            assertNull(conn.readFrame())
            conn.close()
            serverTask.get()
        } finally {
            server.close()
            executor.shutdownNow()
        }
    }

    private fun readMaskedClientFrame(input: BufferedInputStream): ByteArray {
        val b0 = input.read()
        val b1 = input.read()
        assertEquals(0x80, b1 and 0x80) // Client frames must be masked.
        var len = b1 and 0x7F
        if (len == 126) {
            len = ((input.read() shl 8) or input.read())
        }
        val mask = ByteArray(4)
        var off = 0
        while (off < 4) off += input.read(mask, off, 4 - off)
        val payload = ByteArray(len)
        off = 0
        while (off < len) off += input.read(payload, off, len - off)
        for (i in payload.indices) {
            payload[i] = (payload[i].toInt() xor mask[i and 3].toInt()).toByte()
        }
        assert(b0 >= 0)
        return payload
    }

    private fun writeUnmaskedServerFrame(output: OutputStream, fin: Boolean, opcode: Int, payload: ByteArray) {
        output.write((if (fin) 0x80 else 0x00) or (opcode and 0x0F))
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
}
