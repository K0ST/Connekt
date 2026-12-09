package dev.mobra.connekt.transport

import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.TransportKind
import java.io.IOException
import java.util.ArrayDeque
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AccessoryFrameConnectionTest {
    @Test
    fun confirmsCurrentOpenAndReconnectsWhenTheHostChanges() {
        fun probe(id: String) = Frame.withJsonHeader(FrameType.PING, JSONObject().put("aoa_open", id).toString())
        val reads = ArrayDeque(listOf(probe("first"), probe("first"), Frame(FrameType.HELLO_ACK),
            probe("first"), Frame(FrameType.PING), probe("next")))
        val writes = mutableListOf<Frame>()
        val link = object : FrameConnection {
            override val transport = TransportKind.AOA
            override fun writeFrame(frame: Frame) { writes.add(frame) }
            override fun readFrame(): Frame? = reads.poll()
            override fun close() = Unit
        }
        val connection = AccessoryFrameConnection(link)
        connection.writeFrame(Frame.withJsonHeader(FrameType.HELLO, """{"app_id":"example"}"""))
        assertEquals(FrameType.HELLO_ACK, connection.readFrame()?.type)
        assertEquals(2, writes.size)
        val hello = JSONObject(writes.last().headerAsString())
        assertEquals("first", hello.getString("aoa_open"))
        assertEquals("example", hello.getString("app_id"))
        assertEquals(FrameType.PING, connection.readFrame()?.type)
        assertTrue(runCatching { connection.readFrame() }.exceptionOrNull() is IOException)
    }
}
