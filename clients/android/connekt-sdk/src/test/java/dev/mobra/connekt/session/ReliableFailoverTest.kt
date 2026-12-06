package dev.mobra.connekt.session

import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.LanAutoSwitch
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.ReliableSession
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.HelloAckHeader
import dev.mobra.connekt.protocol.HelloHeader
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

class ReliableFailoverTest {

    private class FaultyMockConnection(
        override val transport: TransportKind,
        private val blackholeAfterSeq: Int? = null,
        private val failAfterBlackhole: Int? = null,
    ) : FrameConnection {
        private val closed = AtomicBoolean(false)
        private val seqWrites = AtomicInteger(0)
        private val blackholed = AtomicInteger(0)
        val inbound = LinkedBlockingQueue<Frame>()
        val outbound = LinkedBlockingQueue<Frame>()
        val blackholedCount: Int get() = blackholed.get()

        fun pushFromHub(frame: Frame) {
            inbound.put(frame)
        }

        fun pollToHub(timeoutMs: Long = 5_000L): Frame? {
            return outbound.poll(timeoutMs, TimeUnit.MILLISECONDS)
        }

        override fun readFrame(): Frame? {
            while (!closed.get()) {
                val next = inbound.poll(25, TimeUnit.MILLISECONDS)
                if (next != null) {
                    if (next.type == FrameType.PONG && next.reqId == EOF_SENTINEL) return null
                    return next
                }
            }
            return null
        }

        override fun writeFrame(frame: Frame) {
            if (closed.get()) throw IOException("Connection closed")
            if (frame.hasSeq) {
                val n = seqWrites.incrementAndGet()
                if (blackholeAfterSeq != null && n > blackholeAfterSeq) {
                    val bh = blackholed.incrementAndGet()
                    if (failAfterBlackhole != null && bh > failAfterBlackhole) {
                        close()
                        throw IOException("Simulated USB cable unplugged")
                    }
                    // Silently swallow in-flight frame into broken wire!
                    return
                }
            }
            outbound.put(frame)
        }

        override fun close() {
            if (closed.compareAndSet(false, true)) {
                inbound.put(Frame(type = FrameType.PONG, reqId = EOF_SENTINEL))
            }
        }

        companion object {
            private const val EOF_SENTINEL = -999
        }
    }

    private class ScriptedTransport(
        override val kind: TransportKind,
        private val queue: LinkedBlockingQueue<FrameConnection>,
    ) : FrameTransportClient {
        override suspend fun connect(): FrameConnection {
            while (true) {
                val next = queue.poll(30, TimeUnit.MILLISECONDS)
                if (next != null) return next
                delay(15)
            }
        }
    }

    private val silentLogger = object : ConnektLogger {
        override fun debug(tag: String, message: String) = Unit
        override fun info(tag: String, message: String) = Unit
        override fun warn(tag: String, message: String, throwable: Throwable?) = Unit
    }

    private fun testIdentity() = LocalIdentity(
        peerId = "devFailover/app",
        deviceId = "devFailover",
        packageName = "com.demo.failover",
        appName = "FailoverDemo",
        processName = "com.demo.failover",
        pid = 999,
        model = "Pixel 9",
        manufacturer = "Google",
        osVersion = "15",
    )

    private fun reliableAckFrame(lastRxSeq: Long = 0L, resumed: Boolean = false): Frame {
        val ackJson = """{"hub_id":"pc","hub_version":"0.2.0","accepted_peer_id":"devFailover/app","heartbeat_interval_ms":60000,"caps":["${ProtocolConstants.CAP_RELIABLE_FAILOVER}"],"last_rx_seq":$lastRxSeq,"resumed":$resumed}"""
        return Frame.withJsonHeader(FrameType.HELLO_ACK, ackJson)
    }

    private fun deterministicBytes(len: Int, seed: Int): ByteArray {
        return ByteArray(len) { i -> ((seed + ((i * 31) xor (i ushr 5))) and 0xFF).toByte() }
    }

    @Test
    fun reliableSessionBufferReplayDedupAndReorder() {
        val rs = ReliableSession(maxReplayBytes = 128 * 1024)
        val f1 = rs.stampAndRecord(Frame.streamChunk(1, ByteArray(64 * 1024) { 1 }))
        val f2 = rs.stampAndRecord(Frame.streamChunk(1, ByteArray(64 * 1024) { 2 }))
        assertEquals(1L, f1.seq)
        assertEquals(2L, f2.seq)
        assertFalse("128 KiB window must be full", rs.canSendNewBulk())
        assertTrue("high priority retains extra headroom", rs.canSendNewHigh())

        assertEquals(1, rs.onAck(1L))
        assertTrue(rs.canSendNewBulk())

        val f3 = rs.stampAndRecord(Frame.streamChunk(1, ByteArray(1024) { 3 }))
        assertEquals(3L, f3.seq)
        assertEquals(2, rs.prepareReplay(1L))
        assertEquals(2L, rs.popReplay()?.seq)
        assertEquals(3L, rs.popReplay()?.seq)
        assertEquals(null, rs.popReplay())

        // Inbound dedup & out-of-order reassembly.
        val (out1, _) = rs.onInboundFrame(Frame(FrameType.DATA, payload = "1".toByteArray()).withSeq(1L))
        assertEquals(1, out1.size)
        val (dup1, ackDup) = rs.onInboundFrame(Frame(FrameType.DATA, payload = "1".toByteArray()).withSeq(1L))
        assertTrue(dup1.isEmpty())
        assertTrue(ackDup)
        val (early3, ack3) = rs.onInboundFrame(Frame(FrameType.DATA, payload = "3".toByteArray()).withSeq(3L))
        assertTrue(early3.isEmpty())
        assertTrue(ack3)
        val (drained, _) = rs.onInboundFrame(Frame(FrameType.DATA, payload = "2".toByteArray()).withSeq(2L))
        assertEquals(listOf(2L, 3L), drained.map { it.seq })
        assertEquals(3L, rs.lastContiguousSeq())
    }

    @Test
    fun usbDropMidFileStreamReplaysInFlightChunksOverStandbyLanZeroLoss() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        // USB delivers first 4 sequenced frames, silently swallows next 5, then breaks!
        val adbConn = FaultyMockConnection(TransportKind.ADB, blackholeAfterSeq = 4, failAfterBlackhole = 5)
        val lanConn = FaultyMockConnection(TransportKind.LAN)
        adbQueue.put(adbConn)
        lanQueue.put(lanConn)

        val config = ConnektConfig(
            enableAdb = true,
            enableLan = true,
            lanAutoSwitch = LanAutoSwitch.HOT_STANDBY,
            ackStallTimeoutMs = 250L,
            logger = silentLogger,
        )
        val session = SessionManager(
            testIdentity(),
            config,
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            val h1 = adbConn.pollToHub()!!
            assertEquals(FrameType.HELLO, h1.type)
            val h1Json = h1.headerAsString()
            assertTrue(h1Json.contains("\"session_id\":\""))
            assertTrue(h1Json.contains(ProtocolConstants.CAP_RELIABLE_FAILOVER))
            val sessionId = Regex("\"session_id\":\"([^\"]+)\"").find(h1Json)!!.groupValues[1]
            adbConn.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))

            val h2 = lanConn.pollToHub()!!
            assertEquals(FrameType.HELLO, h2.type)
            assertTrue(h2.headerAsString().contains("\"session_id\":\"$sessionId\""))
            lanConn.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true))

            // Wait until BOTH ADB and LAN are connected.
            withTimeout(3_000L) {
                while (true) {
                    val st = session.connectionState.value
                    if (st is ConnectionState.Connected && st.allTransports.size == 2) break
                    delay(15)
                }
            }

            // Hub-side receiver reading BOTH ADB and LAN through a reorder buffer.
            val hubRx = ReliableSession()
            val assembled = ByteArrayOutputStream()
            val smallMsgs = CopyOnWriteArrayList<String>()
            val streamDone = AtomicBoolean(false)

            val readerJob = launch(Dispatchers.IO) {
                while (!streamDone.get()) {
                    val f = adbConn.outbound.poll(10, TimeUnit.MILLISECONDS)
                        ?: lanConn.outbound.poll(10, TimeUnit.MILLISECONDS)
                        ?: continue
                    if (f.type == FrameType.ACK || f.type == FrameType.PING || f.type == FrameType.PONG) continue
                    val (ready, shouldAck) = hubRx.onInboundFrame(f)
                    if (shouldAck) {
                        lanConn.pushFromHub(Frame.ack(hubRx.lastContiguousSeq()))
                    }
                    for (ord in ready) {
                        when (ord.type) {
                            FrameType.STREAM_CHUNK -> assembled.write(ord.payload)
                            FrameType.DATA -> smallMsgs.add(String(ord.payload))
                            FrameType.STREAM_CLOSE -> {
                                lanConn.pushFromHub(Frame.ack(hubRx.lastContiguousSeq()))
                                streamDone.set(true)
                            }
                            else -> Unit
                        }
                    }
                }
            }

            // Stream 1 MiB (16 x 64 KiB chunks) + 4 small messages across the USB failure!
            val expected = deterministicBytes(1024 * 1024, 0x41)
            val stream = session.openStream("pc", "upload")
            val chunkSize = DEFAULT_STREAM_CHUNK_SIZE
            var idx = 0
            var offset = 0
            while (offset < expected.size) {
                val end = (offset + chunkSize).coerceAtMost(expected.size)
                stream.write(expected.copyOfRange(offset, end))
                if (idx % 4 == 0) {
                    session.send("pc", "stat", "s-$idx".toByteArray())
                }
                offset = end
                idx++
            }
            stream.close()

            withTimeout(5_000L) {
                readerJob.join()
            }

            assertTrue("USB must have dropped >= 5 in-flight frames", adbConn.blackholedCount >= 5)
            assertArrayEquals("1 MiB upload must arrive bit-for-bit intact over LAN", expected, assembled.toByteArray())
            assertEquals(listOf("s-0", "s-4", "s-8", "s-12"), smallMsgs.toList())
        } finally {
            session.stop()
        }
    }

    @Test
    fun halfOpenUsbBlackholeTriggersAckStallFailoverOverLan() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        // USB silently blackholes EVERY sequenced frame forever (never throws IOException!).
        val adbConn = FaultyMockConnection(TransportKind.ADB, blackholeAfterSeq = 0, failAfterBlackhole = null)
        val lanConn = FaultyMockConnection(TransportKind.LAN)
        adbQueue.put(adbConn)
        lanQueue.put(lanConn)

        val config = ConnektConfig(
            enableAdb = true,
            enableLan = true,
            lanAutoSwitch = LanAutoSwitch.HOT_STANDBY,
            ackStallTimeoutMs = 250L,
            logger = silentLogger,
        )
        val session = SessionManager(
            testIdentity(),
            config,
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            adbConn.pollToHub()!!
            adbConn.pushFromHub(reliableAckFrame(0L, false))
            lanConn.pollToHub()!!
            lanConn.pushFromHub(reliableAckFrame(0L, true))

            withTimeout(3_000L) {
                while (true) {
                    val st = session.connectionState.value
                    if (st is ConnectionState.Connected && st.allTransports.size == 2) break
                    delay(15)
                }
            }

            val startMs = System.currentTimeMillis()
            val expected = deterministicBytes(256 * 1024, 0x77)
            val assembled = ByteArrayOutputStream()
            val done = AtomicBoolean(false)
            val hubRx = ReliableSession()

            val hubJob = launch(Dispatchers.IO) {
                while (!done.get()) {
                    val f = lanConn.outbound.poll(25, TimeUnit.MILLISECONDS) ?: continue
                    if (!f.hasSeq) continue
                    val (ready, shouldAck) = hubRx.onInboundFrame(f)
                    if (shouldAck) lanConn.pushFromHub(Frame.ack(hubRx.lastContiguousSeq()))
                    for (ord in ready) {
                        if (ord.type == FrameType.STREAM_CHUNK) assembled.write(ord.payload)
                        if (ord.type == FrameType.STREAM_CLOSE) {
                            lanConn.pushFromHub(Frame.ack(hubRx.lastContiguousSeq()))
                            done.set(true)
                        }
                    }
                }
            }

            val stream = session.openStream("pc", "upload")
            stream.write(expected)
            stream.close()

            withTimeout(3_000L) { hubJob.join() }
            val elapsedMs = System.currentTimeMillis() - startMs
            assertArrayEquals(expected, assembled.toByteArray())
            assertTrue("half-open stall failover must finish promptly (took ${elapsedMs}ms)", elapsedMs < 2_000L)
        } finally {
            session.stop()
        }
    }

    @Test
    fun offlineGraceWindowResumesStreamAndRpcWithoutErrors() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val adbConn = FaultyMockConnection(TransportKind.ADB)
        adbQueue.put(adbConn)

        val config = ConnektConfig(
            enableAdb = true,
            enableLan = true,
            lanAutoSwitch = LanAutoSwitch.HOT_STANDBY,
            sessionResumeTimeoutMs = 3_000L,
            logger = silentLogger,
        )
        val session = SessionManager(
            testIdentity(),
            config,
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            adbConn.pollToHub()!!
            adbConn.pushFromHub(reliableAckFrame(0L, false))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(15)
            }

            // Send STREAM_OPEN + 1 chunk over ADB, then kill ADB completely (0 links -> grace window!).
            val stream = session.openStream("pc", "sync")
            val part1 = deterministicBytes(32 * 1024, 0x11)
            val part2 = deterministicBytes(32 * 1024, 0x22)
            stream.write(part1)

            val hubRx = ReliableSession()
            val assembled = ByteArrayOutputStream()
            // Hub receives STREAM_OPEN (seq 1) and part1 (seq 2).
            repeat(2) {
                val f = adbConn.pollToHub()!!
                val (ready, _) = hubRx.onInboundFrame(f)
                ready.filter { it.type == FrameType.STREAM_CHUNK }.forEach { assembled.write(it.payload) }
            }
            assertEquals(2L, hubRx.lastContiguousSeq())

            // Kill USB completely -> 0 links!
            adbConn.close()
            delay(100)

            // During the offline grace gap, continue writing part2 + close + fire an RPC concurrently!
            val rpcDeferred = async(Dispatchers.IO) {
                session.request("pc", "cmd", "hello-gap".toByteArray(), timeoutMs = 4_000L)
            }
            val writeJob = launch(Dispatchers.IO) {
                stream.write(part2)
                stream.close()
            }

            // After 150ms offline gap, LAN connects and resumes at last_rx_seq = 2!
            delay(150)
            val lanConn = FaultyMockConnection(TransportKind.LAN)
            lanQueue.put(lanConn)
            val helloLan = lanConn.pollToHub()!!
            assertEquals(FrameType.HELLO, helloLan.type)
            lanConn.pushFromHub(reliableAckFrame(lastRxSeq = 2L, resumed = true))

            var sawClose = false
            withTimeout(4_000L) {
                while (!sawClose || !rpcDeferred.isCompleted) {
                    val f = lanConn.outbound.poll(25, TimeUnit.MILLISECONDS) ?: continue
                    if (!f.hasSeq) continue
                    val (ready, _) = hubRx.onInboundFrame(f)
                    lanConn.pushFromHub(Frame.ack(hubRx.lastContiguousSeq()))
                    for (ord in ready) {
                        when (ord.type) {
                            FrameType.STREAM_CHUNK -> assembled.write(ord.payload)
                            FrameType.STREAM_CLOSE -> sawClose = true
                            FrameType.REQ -> {
                                val respHdr = RouteHeader(src = "pc", dst = "devFailover/app", ch = "cmd")
                                val resp = Frame.withJsonHeader(
                                    type = FrameType.RESP,
                                    jsonHeader = respHdr.toJsonString(),
                                    payload = "resumed-reply".toByteArray(),
                                    reqId = ord.reqId,
                                ).withSeq(1L)
                                lanConn.pushFromHub(resp)
                            }
                            else -> Unit
                        }
                    }
                }
                writeJob.join()
            }

            assertArrayEquals(part1 + part2, assembled.toByteArray())
            assertEquals("resumed-reply", rpcDeferred.await().text)
        } finally {
            session.stop()
        }
    }

    @Test
    fun inboundDuplicateAndOutOfOrderFramesAcrossDualLinksDeliverExactOnceInOrder() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val adbConn = FaultyMockConnection(TransportKind.ADB)
        val lanConn = FaultyMockConnection(TransportKind.LAN)
        adbQueue.put(adbConn)
        lanQueue.put(lanConn)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(enableAdb = true, enableLan = true, logger = silentLogger),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        val got = CopyOnWriteArrayList<String>()
        session.onMessage("events") { msg -> got.add(msg.payload.text) }
        session.start()
        try {
            adbConn.pollToHub()!!
            adbConn.pushFromHub(reliableAckFrame(0L, false))
            lanConn.pollToHub()!!
            lanConn.pushFromHub(reliableAckFrame(0L, true))
            withTimeout(2_000L) {
                while (true) {
                    val st = session.connectionState.value
                    if (st is ConnectionState.Connected && st.allTransports.size == 2) break
                    delay(15)
                }
            }

            fun mk(seq: Long): Frame {
                val hdr = RouteHeader(src = "pc", dst = "devFailover/app", ch = "events")
                return Frame.withJsonHeader(FrameType.DATA, hdr.toJsonString(), "e-$seq".toByteArray()).withSeq(seq)
            }

            lanConn.pushFromHub(mk(1L))
            lanConn.pushFromHub(mk(2L))
            // Switchback overlap: duplicate #2 + early #4 & #5 on ADB before #3 arrives on LAN!
            adbConn.pushFromHub(mk(2L))
            adbConn.pushFromHub(mk(4L))
            adbConn.pushFromHub(mk(5L))
            delay(50)
            lanConn.pushFromHub(mk(3L))

            withTimeout(2_000L) {
                while (got.size < 5) delay(15)
            }
            assertEquals(listOf("e-1", "e-2", "e-3", "e-4", "e-5"), got.toList())
        } finally {
            session.stop()
        }
    }
}
