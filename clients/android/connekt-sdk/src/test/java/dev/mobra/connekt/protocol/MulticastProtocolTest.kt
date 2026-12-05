package dev.mobra.connekt.protocol

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MulticastProtocolTest {

    @Test
    fun unicastRouteHeaderOmitsDstsKey() {
        val hdr = RouteHeader(src = "devA/app", dst = "pc", ch = "log")
        val json = hdr.toJsonString()
        assertFalse("Unicast header should not contain dsts", json.contains("\"dsts\""))

        val decoded = RouteHeader.fromJsonString(json)
        assertEquals("devA/app", decoded.src)
        assertEquals("pc", decoded.dst)
        assertEquals("log", decoded.ch)
        assertTrue(decoded.dsts.isEmpty())
    }

    @Test
    fun multicastRouteHeaderRoundTripsDsts() {
        val targets = listOf("pc", "devB/app", "devC/app")
        val hdr = RouteHeader(src = "devA/app", dst = "", ch = "notice", dsts = targets)
        val json = hdr.toJsonString()
        assertTrue("Multicast header should contain dsts", json.contains("\"dsts\""))
        assertFalse("Empty meta must be omitted", json.contains("\"meta\""))

        val decoded = RouteHeader.fromJsonString(json)
        assertEquals("devA/app", decoded.src)
        assertEquals("", decoded.dst)
        assertEquals("notice", decoded.ch)
        assertEquals(targets, decoded.dsts)
        assertTrue(decoded.meta.isEmpty())
    }

    @Test
    fun streamHeaderMetaAndZeroJsonChunkRoundTrip() {
        val meta = mapOf("name" to "dump.hprof", "mime" to "application/octet-stream")
        val hdr = RouteHeader(src = "devA/app", dst = "pc", ch = "files", meta = meta)
        val json = hdr.toJsonString()
        assertTrue(json.contains("\"meta\""))
        val decoded = RouteHeader.fromJsonString(json)
        assertEquals(meta, decoded.meta)

        val payload = ByteArray(1024) { (it * 13).toByte() }
        val chunk = Frame.streamChunk(streamId = 99, payload = payload)
        assertEquals(0, chunk.header.size)
        val wire = chunk.encode()
        assertEquals(ProtocolConstants.FIXED_HEADER_LEN + payload.size, wire.size)
        val parsed = Frame.decode(wire)
        assertEquals(FrameType.STREAM_CHUNK, parsed.type)
        assertEquals(99, parsed.streamId)
        assertEquals(0, parsed.header.size)
        assertTrue(payload.contentEquals(parsed.payload))
    }
}
