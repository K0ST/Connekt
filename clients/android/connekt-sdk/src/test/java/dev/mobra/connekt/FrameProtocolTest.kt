package dev.mobra.connekt

import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.ProtocolConstants
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream

class FrameProtocolTest {
    @Test
    fun goldenTestVectorMatchesSpecAndRustCore() {
        val expectedHex = "434b" +
            "01" +
            "10" +
            "00" +
            "00000000" +
            "00000000" +
            "002a" +
            "00000005" +
            "7b22737263223a227063222c22647374223a22646576312f61707041222c226368223a2270696e67227d" +
            "68656c6c6f"

        val headerJson = """{"src":"pc","dst":"dev1/appA","ch":"ping"}"""
        val frame = Frame.withJsonHeader(
            type = FrameType.DATA,
            jsonHeader = headerJson,
            payload = "hello".toByteArray(Charsets.UTF_8),
        )

        val encoded = frame.encode()
        assertEquals(66, encoded.size)
        val actualHex = encoded.joinToString("") { "%02x".format(it.toInt() and 0xFF) }
        assertEquals(expectedHex, actualHex)

        val decoded = Frame.decode(encoded)
        assertEquals(frame, decoded)
        assertEquals(headerJson, decoded.headerAsString())
        assertArrayEquals("hello".toByteArray(Charsets.UTF_8), decoded.payload)
    }

    @Test
    fun streamRoundtripAndCleanEof() {
        val f1 = Frame(FrameType.PING)
        val f2 = Frame(
            type = FrameType.RESP,
            reqId = 42,
            flags = ProtocolConstants.FLAG_IS_ERROR,
            header = """{"src":"pc","dst":"a","ch":"c"}""".toByteArray(Charsets.UTF_8),
            payload = byteArrayOf(1, 2, 3),
        )

        val out = ByteArrayOutputStream()
        Frame.writeTo(out, f1)
        Frame.writeTo(out, f2)

        val input = ByteArrayInputStream(out.toByteArray())
        val r1 = Frame.readFrom(input)
        val r2 = Frame.readFrom(input)
        val r3 = Frame.readFrom(input)

        assertEquals(f1, r1)
        assertEquals(f2, r2)
        assertTrue(r2!!.isError)
        assertNull(r3)
    }

    @Test
    fun rejectsBadMagicAndOversizePayload() {
        val bad = Frame(FrameType.PING).encode()
        bad[0] = 'X'.code.toByte()
        try {
            Frame.decode(bad)
            fail("Expected invalid magic to throw")
        } catch (_: ConnektException) {
            // expected
        }

        val big = Frame(FrameType.DATA, payload = ByteArray(64)).encode()
        try {
            Frame.decode(big, maxPayloadLen = 32)
            fail("Expected oversize payload to throw")
        } catch (_: ConnektException) {
            // expected
        }
    }
}
