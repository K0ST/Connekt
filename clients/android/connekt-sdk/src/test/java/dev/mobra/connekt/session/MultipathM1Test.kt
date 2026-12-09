package dev.mobra.connekt.session

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnectionInfo
import dev.mobra.connekt.NoopConnektLogger
import dev.mobra.connekt.Payload
import dev.mobra.connekt.internal.LinkProfiler
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.MultipathReliableState
import dev.mobra.connekt.internal.ReqDedupCache
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.internal.decodePongRttMs
import dev.mobra.connekt.internal.encodePingProbe
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

class MultipathM1Test {

    private class MockConn(
        override val transport: TransportKind,
        override val customPhysicalGroup: String? = null,
        private val onWrite: ((Frame) -> Unit)? = null,
    ) : FrameConnection {
        private val closed = AtomicBoolean(false)
        val inbound = LinkedBlockingQueue<Frame>()
        val outbound = LinkedBlockingQueue<Frame>()

        fun pushFromHub(frame: Frame) {
            inbound.put(frame)
        }

        fun pollToHub(timeoutMs: Long = 3_000L): Frame? = outbound.poll(timeoutMs, TimeUnit.MILLISECONDS)

        override fun readFrame(): Frame? {
            while (!closed.get()) {
                val f = inbound.poll(20, TimeUnit.MILLISECONDS)
                if (f != null) return f
            }
            return null
        }

        override fun writeFrame(frame: Frame) {
            if (closed.get()) throw IOException("closed")
            onWrite?.invoke(frame)
            outbound.put(frame)
        }

        override fun close() {
            closed.set(true)
        }
    }

    private class StaticTransport(
        override val kind: TransportKind,
        private val conn: FrameConnection,
    ) : FrameTransportClient {
        private val served = AtomicBoolean(false)
        override suspend fun connect(): FrameConnection {
            if (served.compareAndSet(false, true)) return conn
            delay(60_000L)
            throw IOException("no more connections")
        }
    }

    private val silentLogger = NoopConnektLogger

    private fun testIdentity(): LocalIdentity = LocalIdentity(
        peerId = "mp-dev/com.demo.mp",
        deviceId = "mp-dev",
        packageName = "com.demo.mp",
        appName = "MultipathDemo",
        processName = "com.demo.mp",
        pid = 999,
        model = "Pixel 9",
        manufacturer = "Google",
        osVersion = "15",
    )

    private fun multipathHelloAck(resumed: Boolean): Frame {
        val json = """
            {
              "hub_id": "hub-mp-1",
              "hub_version": "0.3.0",
              "accepted_peer_id": "mp-dev/com.demo.mp",
              "heartbeat_interval_ms": 10000,
              "caps": ["reliable_failover", "parallel_links_v1", "multipath_v1"],
              "last_rx_seq": 0,
              "resumed": $resumed
            }
        """.trimIndent()
        return Frame.withJsonHeader(FrameType.HELLO_ACK, json)
    }

    @Test
    fun domainScopedSequencingAndPingProbeCodec() {
        val state = MultipathReliableState()
        val conn = MockConn(TransportKind.ADB)

        val d1 = state.stampAndRecord(Frame(FrameType.DATA, payload = "a".toByteArray()), conn)
        val s1 = state.stampAndRecord(Frame(FrameType.STREAM_OPEN, streamId = 1), conn)
        val s2 = state.stampAndRecord(Frame(FrameType.STREAM_OPEN, streamId = 3), conn)
        val d2 = state.stampAndRecord(Frame(FrameType.REQ, reqId = 1, payload = "b".toByteArray()), conn)

        assertEquals(1L, d1.seq)
        assertEquals(2L, d2.seq)
        assertEquals(1L, s1.seq)
        assertEquals(1L, s2.seq)

        // Inbound out-of-order stream frame (seq=2 before seq=1) must NOT block Lane 0 delivery.
        val rx = MultipathReliableState()
        val oooStream = Frame(FrameType.STREAM_CHUNK, streamId = 2, payload = byteArrayOf(1, 2)).withSeq(2L)
        assertTrue(rx.onInboundFrame(oooStream).ready.isEmpty())
        val lane0 = Frame(FrameType.DATA, payload = "hi".toByteArray()).withSeq(1L)
        val lane0Res = rx.onInboundFrame(lane0)
        assertEquals(1, lane0Res.ready.size)
        assertEquals(1L, rx.lane0RxSeq())

        // Ping probe roundtrip.
        val origin = 10_000_000L
        val payload = encodePingProbe(origin, nowNanos = origin + 5_000_000L)
        val rtt = decodePongRttMs(origin, payload, nowNanos = origin + 17_500_000L)
        assertNotNull(rtt)
        assertEquals(12.5, rtt!!, 0.2)
    }

    @Test
    fun linkProfilerRoutesLane0AwayFromCongestedLinkAndAppliesHysteresis() {
        val profiler = LinkProfiler()
        val usb = MockConn(TransportKind.ADB)
        val lan = MockConn(TransportKind.LAN)
        val usbQueued = AtomicLong(0L)
        val lanQueued = AtomicLong(0L)
        val t0 = 1_000_000_000L

        profiler.addLink(usb, usbQueued, t0)
        profiler.addLink(lan, lanQueued, t0)
        profiler.recordRttMs(usb, 2.0, t0)
        profiler.recordRttMs(lan, 8.0, t0)

        // Uncongested: USB wins Lane 0.
        assertSame(usb, profiler.selectLane0Link(nowNanos = t0))

        // Congested USB (2 MiB queued): LAN wins Lane 0 immediately!
        usbQueued.set(2L * 1024L * 1024L)
        assertSame(lan, profiler.selectLane0Link(nowNanos = t0))
        usbQueued.set(0L)

        // Pin stream 1 to USB.
        val (first, migrated0) = profiler.selectStreamLink(1, nowNanos = t0)!!
        assertSame(usb, first)
        assertFalse(migrated0)

        // USB degrades (40ms vs LAN 5ms): <3s must NOT migrate (anti-ping-pong hysteresis).
        profiler.recordRttMs(usb, 40.0, t0 + 500_000_000L)
        profiler.recordRttMs(usb, 40.0, t0 + 1_000_000_000L)
        profiler.recordRttMs(usb, 40.0, t0 + 1_500_000_000L)
        profiler.recordRttMs(lan, 5.0, t0 + 1_500_000_000L)
        val (stillUsb, migrated1) = profiler.selectStreamLink(1, nowNanos = t0 + 1_500_000_000L)!!
        assertSame(usb, stillUsb)
        assertFalse(migrated1)

        // Sustained advantage >= 3s DOES migrate.
        val (nowLan, migrated2) = profiler.selectStreamLink(1, nowNanos = t0 + 5_000_000_000L)!!
        assertSame(lan, nowLan)
        assertTrue(migrated2)
    }

    @Test
    fun orderedPreferencesUseLatencyWithinEachPolicyFamily() {
        val profiler = LinkProfiler()
        val adb = MockConn(TransportKind.ADB)
        val aoa = MockConn(TransportKind.AOA)
        val lan = MockConn(TransportKind.LAN)
        val usbmux = MockConn(TransportKind.USBMUX)
        val now = 1_000_000_000L
        for ((link, rtt) in listOf(adb to 40.0, aoa to 25.0, lan to 5.0, usbmux to 1.0)) {
            profiler.addLink(link, AtomicLong(0L), now)
            profiler.recordRttMs(link, rtt, now)
        }
        // USBMUX shares a physical group label but is outside Android's USB policy family.
        val preferUsb = listOf("usb", "lan")
        assertSame(aoa, profiler.selectLane0Link(preferUsb, now, usePolicyOrder = true))
        assertSame(lan, profiler.selectLane0Link(listOf("lan", "usb"), now, usePolicyOrder = true))
        profiler.setHealthy(aoa, false)
        assertSame(adb, profiler.selectLane0Link(preferUsb, now, usePolicyOrder = true))
        profiler.setHealthy(adb, false)
        assertSame(lan, profiler.selectLane0Link(preferUsb, now, usePolicyOrder = true))
        profiler.setHealthy(aoa, true)
        assertSame(aoa, profiler.selectLane0Link(preferUsb, now, usePolicyOrder = true))
        assertSame(usbmux, profiler.selectLane0Link(nowNanos = now, usePolicyOrder = true))
        assertSame(usbmux, profiler.selectLane0Link(preferUsb, now, usePolicyOrder = false))
    }

    @Test
    fun reqDedupCacheIsBoundedAndDropsDuplicates() {
        val cache = ReqDedupCache(capacity = 16)
        assertTrue(cache.checkAndRecord(42))
        assertFalse(cache.checkAndRecord(42))
        for (i in 100 until 120) {
            assertTrue(cache.checkAndRecord(i))
        }
        // 42 was evicted once >16 newer entries arrived.
        assertTrue(cache.checkAndRecord(42))
    }

    @Test
    fun blockedStreamWriterOnUsbNeverBlocksLane0RpcOnLanAndFiresConnectionInfo() = runBlocking {
        val usbWriteEntered = CountDownLatch(1)
        val releaseUsbWrite = CountDownLatch(1)
        val usb = MockConn(TransportKind.ADB) { frame ->
            if (frame.type == FrameType.STREAM_CHUNK) {
                usbWriteEntered.countDown()
                releaseUsbWrite.await(5, TimeUnit.SECONDS)
            }
        }
        val lan = MockConn(TransportKind.LAN)

        val cfg = ConnektConfig(
            requestTimeoutMs = 3_000L,
            advanced = AdvancedConfig(enableLanDiscovery = false, logger = silentLogger),
        )
        val sm = SessionManager(
            identity = testIdentity(),
            config = cfg,
            initialTransports = listOf(
                StaticTransport(TransportKind.ADB, usb),
                StaticTransport(TransportKind.LAN, lan),
            ),
        )
        val observedConnections = CopyOnWriteArrayList<ConnectionInfo>()
        val sub = sm.onConnectionChanged { observedConnections.add(it) }
        val reqCount = AtomicInteger(0)
        sm.onRequest("rpc") { req ->
            reqCount.incrementAndGet()
            Payload.of("echo:${req.text}")
        }

        try {
            sm.start()
            // Complete handshakes on USB first, then LAN.
            val usbHello = usb.pollToHub()!!
            assertEquals(FrameType.HELLO, usbHello.type)
            assertTrue(usbHello.headerAsString().contains(ProtocolConstants.CAP_MULTIPATH_V1))
            usb.pushFromHub(multipathHelloAck(resumed = false))

            val lanHello = lan.pollToHub()!!
            assertEquals(FrameType.HELLO, lanHello.type)
            lan.pushFromHub(multipathHelloAck(resumed = true))

            withTimeout(3_000L) {
                while (sm.connection.paths.size < 2 || observedConnections.none { it.paths.size == 2 }) delay(15)
            }
            assertEquals(2, sm.connection.paths.size)
            assertTrue(observedConnections.any { it.paths.size == 2 })

            // Open stream on USB and block USB's writer mid-STREAM_CHUNK.
            val stream = sm.openStream(ProtocolConstants.PEER_PC, "bulk", emptyMap())
            // Push enough chunks so USB writer blocks and USB queuedBytes rises above LAN.
            val chunk = ByteArray(128 * 1024) { 7 }
            val streamWriter = async(Dispatchers.IO) {
                repeat(4) { stream.write(chunk) }
            }
            assertTrue("USB writer must enter STREAM_CHUNK", usbWriteEntered.await(3, TimeUnit.SECONDS))
            delay(60) // let subsequent chunks queue on USB so USB drain latency > LAN

            // Fire Lane 0 RPC while USB is completely blocked! Must route to LAN immediately!
            val rpcDeferred = async(Dispatchers.IO) {
                sm.request(ProtocolConstants.PEER_PC, "rpc", "ping-fast".toByteArray(), timeoutMs = 2_000L)
            }
            val lanReq = withTimeout(2_000L) {
                withContext(Dispatchers.IO) {
                    var found: Frame? = null
                    while (found == null) {
                        val f = lan.pollToHub(50)
                        if (f?.type == FrameType.REQ) found = f
                    }
                    found
                }
            }
            assertEquals("ping-fast", lanReq.payload.toString(Charsets.UTF_8))

            // Reply to RPC over LAN while USB is STILL blocked!
            val respHeader = RouteHeader(src = ProtocolConstants.PEER_PC, dst = "mp-dev/com.demo.mp", ch = "rpc").toJsonString()
            lan.pushFromHub(Frame.withJsonHeader(FrameType.RESP, respHeader, "pong-fast".toByteArray(), reqId = lanReq.reqId).withSeq(1L))
            assertEquals("pong-fast", rpcDeferred.await().text)

            // Verify inbound REQ dedup: deliver two identical REQ frames (seq=2 and seq=3 with same reqId=77).
            val dupHdr = RouteHeader(src = ProtocolConstants.PEER_PC, dst = "mp-dev/com.demo.mp", ch = "rpc").toJsonString()
            lan.pushFromHub(Frame.withJsonHeader(FrameType.REQ, dupHdr, "once".toByteArray(), reqId = 77).withSeq(2L))
            lan.pushFromHub(Frame.withJsonHeader(FrameType.REQ, dupHdr, "once".toByteArray(), reqId = 77).withSeq(3L))
            delay(150)
            assertEquals(1, reqCount.get())

            releaseUsbWrite.countDown()
            streamWriter.cancel()
        } finally {
            releaseUsbWrite.countDown()
            sub.cancel()
            sm.stop()
        }
    }

    @Test
    fun fullLanWriterLetsAnIndependentUsbStreamPass() = runBlocking {
        val release = CountDownLatch(1)
        val blocked = CountDownLatch(1)
        val lan = MockConn(TransportKind.LAN) { frame ->
            if (frame.type == FrameType.STREAM_CHUNK) {
                blocked.countDown()
                release.await(5, TimeUnit.SECONDS)
            }
        }
        val usb = MockConn(TransportKind.ADB)
        val sm = SessionManager(testIdentity(), ConnektConfig(advanced = AdvancedConfig(
            enableLanDiscovery = false, logger = silentLogger, ackStallTimeoutMs = 10_000,
        )), listOf(StaticTransport(TransportKind.ADB, usb), StaticTransport(TransportKind.LAN, lan)))
        sm.start()
        try {
            assertEquals(FrameType.HELLO, usb.pollToHub()?.type)
            usb.pushFromHub(multipathHelloAck(false))
            withTimeout(2_000) { while (!sm.isConnected) delay(5) }
            assertEquals(FrameType.HELLO, lan.pollToHub()?.type)
            lan.pushFromHub(multipathHelloAck(true))
            withTimeout(2_000) { while (sm.connection.paths.size < 2) delay(5) }

            val slow = sm.openStream("pc", "slow", mapOf("_mp_group" to "lan"))
            val fast = sm.openStream("pc", "fast", mapOf("_mp_group" to "usb"))
            slow.write(byteArrayOf(1))
            assertTrue(blocked.await(2, TimeUnit.SECONDS))
            repeat(SessionManager.MULTIPATH_WORKER_STREAM_CAP) { slow.write(byteArrayOf(2)) }
            assertTrue(slow.tryWrite(byteArrayOf(3)))
            withTimeout(2_000) {
                fast.write(byteArrayOf(4))
                while (usb.outbound.none { it.streamId == fast.streamId && it.type == FrameType.STREAM_CHUNK }) delay(5)
            }
            release.countDown()
            withTimeout(2_000) {
                while (lan.outbound.none { it.streamId == slow.streamId && it.payload.contentEquals(byteArrayOf(3)) }) delay(5)
            }
            val chunks = lan.outbound.filter { it.streamId == slow.streamId && it.type == FrameType.STREAM_CHUNK }
            assertEquals(listOf(1) + List(SessionManager.MULTIPATH_WORKER_STREAM_CAP) { 2 } + 3,
                chunks.map { it.payload.single().toInt() })
        } finally {
            release.countDown()
            sm.stop()
        }
    }

    @Test
    fun partialResumeDetectsAnotherStallOnTheNewLink() {
        val state = MultipathReliableState()
        val old = MockConn(TransportKind.ADB)
        val next = MockConn(TransportKind.LAN)
        repeat(2) { state.stampAndRecord(Frame(FrameType.STREAM_CHUNK, streamId = 3, payload = byteArrayOf(1)), old) }
        assertEquals(1, state.prepareAllReplays(0, mapOf(3 to 1L)))
        val (domain, frame) = requireNotNull(state.popNextReplay())
        state.recordReplaySent(domain, frame.seq, next)
        assertEquals(0L, state.linkUnackedBytes(listOf(old)))
        assertEquals(listOf(next), state.stalledLinks(0, listOf(next)))
    }

    @Test
    fun recordReplaySentUpdatesConnAndStalledLinksIgnoresEvictedConnections() {
        val state = MultipathReliableState()
        val conn1 = MockConn(TransportKind.ADB)
        val conn2 = MockConn(TransportKind.LAN)

        val d1 = state.stampAndRecord(Frame(FrameType.DATA, payload = "lane0".toByteArray()), conn1)
        val s1 = state.stampAndRecord(Frame(FrameType.STREAM_OPEN, streamId = 1, payload = "s1".toByteArray()), conn1)
        assertTrue(state.linkUnackedBytes(listOf(conn1)) > 0L)
        assertEquals(0L, state.linkUnackedBytes(listOf(conn2)))

        // With conn1 evicted (not in activeConns), stalledLinks must NOT return conn1.
        assertTrue(state.stalledLinks(0L, listOf(conn2)).isEmpty())
        assertEquals(1, state.stalledLinks(0L, listOf(conn1, conn2)).size)
        assertSame(conn1, state.stalledLinks(0L, listOf(conn1, conn2)).first())

        // Prepare replays for evicted conn1 and dispatch them onto conn2 via recordReplaySent.
        val queued = state.prepareReplaysForEvictedLink(conn1)
        assertEquals(2, queued)
        while (true) {
            val (domain, frame) = state.popNextReplay() ?: break
            state.recordReplaySent(domain, frame.seq, conn2)
        }

        // Now SentMeta points to conn2: linkUnackedBytes moved and stalledLinks reports conn2.
        assertEquals(0L, state.linkUnackedBytes(listOf(conn1)))
        assertTrue(state.linkUnackedBytes(listOf(conn2)) > 0L)
        val stalled = state.stalledLinks(0L, listOf(conn2))
        assertEquals(1, stalled.size)
        assertSame(conn2, stalled.first())
        assertEquals(1L, d1.seq)
        assertEquals(1L, s1.seq)
    }

    @Test
    fun removeTransportInMultipathTriggersReplayAndResetsWhenEmpty() = runBlocking {
        val usb = MockConn(TransportKind.ADB)
        val lan = MockConn(TransportKind.LAN)
        val cfg = ConnektConfig(
            requestTimeoutMs = 3_000L,
            advanced = AdvancedConfig(enableLanDiscovery = false, logger = silentLogger),
        )
        val sm = SessionManager(
            identity = testIdentity(),
            config = cfg,
            initialTransports = listOf(
                StaticTransport(TransportKind.ADB, usb),
                StaticTransport(TransportKind.LAN, lan),
            ),
        )
        try {
            sm.start()
            val usbHello = usb.pollToHub()!!
            assertEquals(FrameType.HELLO, usbHello.type)
            usb.pushFromHub(multipathHelloAck(resumed = false))

            val lanHello = lan.pollToHub()!!
            assertEquals(FrameType.HELLO, lanHello.type)
            lan.pushFromHub(multipathHelloAck(resumed = true))

            withTimeout(3_000L) {
                while (sm.connection.paths.size < 2) delay(15)
            }

            // Send a reliable message over USB (default preferred/lower RTT) without ACKing it.
            sm.send(ProtocolConstants.PEER_PC, "events", "must-replay".toByteArray())
            val firstTx = withTimeout(2_000L) {
                withContext(Dispatchers.IO) {
                    var found: Frame? = null
                    while (found == null) {
                        val f = usb.pollToHub(50)
                        if (f?.type == FrameType.DATA) found = f
                    }
                    found
                }
            }
            assertEquals("must-replay", firstTx.payload.toString(Charsets.UTF_8))

            // Explicitly remove USB transport; surviving LAN must receive the replayed frame.
            sm.removeTransport(TransportKind.ADB)
            val replayed = withTimeout(2_000L) {
                withContext(Dispatchers.IO) {
                    var found: Frame? = null
                    while (found == null) {
                        val f = lan.pollToHub(50)
                        if (f?.type == FrameType.DATA) found = f
                    }
                    found
                }
            }
            assertEquals(firstTx.seq, replayed.seq)
            assertEquals("must-replay", replayed.payload.toString(Charsets.UTF_8))
            assertEquals(1, sm.connection.paths.size)
            assertEquals("lan", sm.connection.paths.first().group)

            // Removing the last transport resets multipath/session cleanly.
            sm.removeTransport(TransportKind.LAN)
            assertFalse(sm.isConnected)
            assertTrue(sm.connection.paths.isEmpty())
        } finally {
            sm.stop()
        }
    }

    @Test
    fun streamCloseTombstoneReAcksDuplicateTailFrameWithoutLeakingStreamRx() {
        val state = MultipathReliableState()
        val usb = MockConn(TransportKind.ADB)
        val lan = MockConn(TransportKind.LAN)
        val sid = 42
        val t0 = 10_000_000_000L

        val open = Frame(FrameType.STREAM_OPEN, streamId = sid).withSeq(1L)
        val chunk = Frame(FrameType.STREAM_CHUNK, streamId = sid, payload = "hello".toByteArray()).withSeq(2L)
        val close = Frame(FrameType.STREAM_CLOSE, streamId = sid).withSeq(3L)

        assertEquals(1, state.onInboundFrame(open, usb, t0).ready.size)
        assertEquals(1, state.onInboundFrame(chunk, usb, t0 + 1_000L).ready.size)
        assertEquals(1, state.activeStreamRxCount())

        val closeRes = state.onInboundFrame(close, usb, t0 + 2_000L)
        assertEquals(1, closeRes.ready.size)
        assertTrue(closeRes.hasImmediateAck)
        assertEquals(0, state.activeStreamRxCount())

        val initialAcks = state.takeImmediateAcks()
        assertEquals(1, initialAcks.size)
        assertEquals(sid, initialAcks[0].first)
        assertEquals(3L, initialAcks[0].second)
        assertSame(usb, initialAcks[0].third)

        // Late duplicate tail frames (chunk seq=2 and close seq=3) arriving on LAN must be
        // silently dropped and re-ACKed at finalSeq=3 without recreating a streamRx buffer.
        val dupChunkRes = state.onInboundFrame(chunk, lan, t0 + 5_000_000L)
        assertTrue(dupChunkRes.ready.isEmpty())
        assertEquals(0L, dupChunkRes.deliveredBytes)
        assertTrue(dupChunkRes.hasImmediateAck)
        assertEquals(0, state.activeStreamRxCount())

        val dupCloseRes = state.onInboundFrame(close, lan, t0 + 6_000_000L)
        assertTrue(dupCloseRes.ready.isEmpty())
        assertEquals(0, state.activeStreamRxCount())

        val reAcks = state.takeImmediateAcks()
        assertEquals(1, reAcks.size)
        assertEquals(sid, reAcks[0].first)
        assertEquals(3L, reAcks[0].second)
        assertSame(lan, reAcks[0].third)

        // reset() clears tombstones cleanly.
        state.reset()
        val freshRes = state.onInboundFrame(chunk, lan, t0 + 7_000_000L)
        assertTrue(freshRes.ready.isEmpty())
        assertEquals(1, state.activeStreamRxCount())
    }

    @Test
    fun perLinkAckProgressPreventsFalseEvictionOnActiveLink() {
        val state = MultipathReliableState()
        val wifi = MockConn(TransportKind.LAN)
        val usb = MockConn(TransportKind.ADB)

        // Two streams share the Wi-Fi link; Stream 1 makes ACK progress while Stream 2 waits behind it.
        val s1f1 = state.stampAndRecord(Frame(FrameType.STREAM_OPEN, streamId = 1), wifi)
        val s1f2 = state.stampAndRecord(Frame(FrameType.STREAM_CHUNK, streamId = 1, payload = byteArrayOf(1)), wifi)
        val s2f1 = state.stampAndRecord(Frame(FrameType.STREAM_OPEN, streamId = 2), wifi)
        assertEquals(1L, s1f1.seq)
        assertEquals(2L, s1f2.seq)
        assertEquals(1L, s2f1.seq)

        val timeoutMs = 100L
        Thread.sleep(130L)

        // Stream 1 receives an ACK on Wi-Fi: per-link ACK progress refreshes Wi-Fi even though
        // Stream 2 has been unacked for >100ms.
        val ackNow = System.nanoTime()
        val ackRes = state.onAck(domain = 1, ackSeq = 1L, nowNanos = ackNow)
        assertEquals(1, ackRes.freed)

        val notStalled = state.stalledLinks(timeoutMs, listOf(wifi, usb), nowNanos = ackNow + 20_000_000L)
        assertTrue("Active Wi-Fi link must not be falsely evicted: $notStalled", notStalled.isEmpty())

        // Once the link itself goes silent past timeoutMs with no ACKs on any domain, it IS reported stalled.
        val trulyStalled = state.stalledLinks(timeoutMs, listOf(wifi, usb), nowNanos = ackNow + 150_000_000L)
        assertEquals(1, trulyStalled.size)
        assertSame(wifi, trulyStalled.first())
    }

    @Test
    fun healthyPathGroupsFallsBackToActiveConnectionsWhenNotMultipathAndRespectsAgreedPolicy() = runBlocking {
        val usb = MockConn(TransportKind.ADB)
        val lan = MockConn(TransportKind.LAN)
        val cfg = ConnektConfig(
            requestTimeoutMs = 3_000L,
            advanced = AdvancedConfig(enableLanDiscovery = false, logger = silentLogger),
        )
        val sm = SessionManager(
            identity = testIdentity(),
            config = cfg,
            initialTransports = listOf(
                StaticTransport(TransportKind.ADB, usb),
                StaticTransport(TransportKind.LAN, lan),
            ),
        )
        try {
            sm.start()
            val usbHello = usb.pollToHub()!!
            assertEquals(FrameType.HELLO, usbHello.type)
            // Single-path (no multipath_v1 cap) with Hub-agreed prefer=["lan", "usb"].
            val singlePathAck = Frame.withJsonHeader(
                FrameType.HELLO_ACK,
                """
                {
                  "hub_id": "hub-sp-1",
                  "hub_version": "0.3.0",
                  "accepted_peer_id": "mp-dev/com.demo.mp",
                  "heartbeat_interval_ms": 10000,
                  "caps": ["reliable_failover", "connection_policy_v1"],
                  "connection": {"allow": ["usb", "lan"], "prefer": ["lan", "usb"]},
                  "wired_usb": true,
                  "last_rx_seq": 0,
                  "resumed": false
                }
                """.trimIndent(),
            )
            usb.pushFromHub(singlePathAck)

            val lanHello = lan.pollToHub()!!
            assertEquals(FrameType.HELLO, lanHello.type)
            val lanAck = Frame.withJsonHeader(
                FrameType.HELLO_ACK,
                """
                {
                  "hub_id": "hub-sp-1",
                  "hub_version": "0.3.0",
                  "accepted_peer_id": "mp-dev/com.demo.mp",
                  "heartbeat_interval_ms": 10000,
                  "caps": ["reliable_failover", "connection_policy_v1"],
                  "connection": {"allow": ["usb", "lan"], "prefer": ["lan", "usb"]},
                  "wired_usb": false,
                  "last_rx_seq": 0,
                  "resumed": true
                }
                """.trimIndent(),
            )
            lan.pushFromHub(lanAck)

            withTimeout(3_000L) {
                while (sm.connection.paths.size < 2) delay(15)
            }
            assertFalse(sm.isMultipathNegotiated())
            // Non-multipath must still report active physical groups in agreed prefer order.
            assertEquals(listOf("lan", "usb"), sm.healthyPathGroups())
        } finally {
            sm.stop()
        }
    }
    @Test fun deferredReplayIsDiscardedWhenHubStartsFreshSession() = runBlocking {
        val usb = MockConn(TransportKind.ADB)
        val blocked = CountDownLatch(1)
        val allow = CountDownLatch(1)
        val lan = MockConn(TransportKind.LAN) { f ->
            if (f.type == FrameType.STREAM_CHUNK || f.type == FrameType.STREAM_OPEN) {
                blocked.countDown()
                allow.await(8, TimeUnit.SECONDS)
            }
        }
        val sm = SessionManager(testIdentity(),
            ConnektConfig(advanced=AdvancedConfig(logger=silentLogger, ackStallTimeoutMs=30_000,
                sessionResumeTimeoutMs=2000)),
            listOf(StaticTransport(TransportKind.ADB, usb),StaticTransport(TransportKind.LAN,lan)))
        sm.start()
        try {
            check(usb.pollToHub()?.type == FrameType.HELLO)
            usb.pushFromHub(multipathHelloAck(false))
            withTimeout(2000) { while (sm.connection.paths.size != 1) delay(5) }
            check(lan.pollToHub()?.type == FrameType.HELLO)
            lan.pushFromHub(multipathHelloAck(true))
            withTimeout(2000) { while (sm.connection.paths.size != 2) delay(5) }
            val stream = sm.openStream("pc","old-file",mapOf("_mp_group" to "usb"))
            repeat(100) { stream.write(byteArrayOf(9,9,it.toByte())) }
            withTimeout(3000) { while (usb.outbound.count { it.type == FrameType.STREAM_CHUNK } < 100) delay(5) }
            usb.close()
            check(blocked.await(2,TimeUnit.SECONDS))
            delay(150)
            lan.close()
            withTimeout(2000) { while (sm.isConnected) delay(5) }
            val oldGen = sm.fileGeneration
            val fresh = MockConn(TransportKind.ADB)
            sm.replaceTransport(StaticTransport(TransportKind.ADB,fresh))
            check(fresh.pollToHub()?.type == FrameType.HELLO)
            fresh.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK,
                multipathHelloAck(false).headerAsString().replace("hub-mp-1","new-hub")))
            withTimeout(2000) { while (!sm.isConnected || sm.fileGeneration == oldGen) delay(5) }
            sm.send("pc", "fresh", byteArrayOf(1))
            withTimeout(1500) { while (fresh.outbound.none { it.type == FrameType.DATA }) delay(5) }
            assertTrue(fresh.outbound.none { it.type == FrameType.STREAM_CHUNK })
        } finally { allow.countDown(); sm.stop() }
    }
    @Test fun silentAccessoryDisconnectsAfterReadTimeout() = runBlocking {
        val pipe = MockConn(TransportKind.AOA)
        val accessory = dev.mobra.connekt.transport.AccessoryFrameConnection(pipe)
        val sm = SessionManager(testIdentity(),
            ConnektConfig(advanced=AdvancedConfig(logger=silentLogger, readTimeoutMs=100, ackStallTimeoutMs=100)),
            listOf(StaticTransport(TransportKind.AOA,accessory)))
        sm.start()
        try {
            assertEquals(FrameType.HELLO,pipe.pollToHub()?.type)
            pipe.pushFromHub(multipathHelloAck(false))
            withTimeout(2000) { while (!sm.isConnected) delay(5) }
            withTimeout(2_000) { while (sm.isConnected) delay(10) }
            assertTrue(sm.connection.paths.isEmpty())
        } finally { sm.stop() }
    }


    @Test
    fun largeFileUploadKeepsSlowWifiTailBounded() = runBlocking { uploadWithConstrainedReceiver(false) }

    @Test
    fun uploadHonorsOneDiskWindowAcrossBothFastWorkers() = runBlocking { uploadWithConstrainedReceiver(true) }

    private suspend fun uploadWithConstrainedReceiver(slowDisk: Boolean) {
        val mib = 1024 * 1024
        val sourceBytes = ByteArray(16 * mib) { (it * 31 % 251).toByte() }
        val received = ByteArray(sourceBytes.size)
        data class Range(var pos: Int, val end: Int)
        val active = HashMap<Int, Range>()
        val completed = java.util.BitSet(received.size)
        val lock = Any()
        var wifiBytes = 0
        var wifiAtLastUsb = 0
        val diskWindow = 512 * 1024
        var diskWritten = 0
        var maxOutstanding = 0
        var progressQueries = 0
        val replySeq = AtomicLong()
        val channel = "__connekt.file.v1/upload"
        fun makePeer(kind: TransportKind): MockConn {
            lateinit var conn: MockConn
            conn = MockConn(kind) { frame ->
                when (frame.type) {
                    FrameType.STREAM_CHUNK -> {
                        val bytes = frame.payload
                        if (!slowDisk && kind == TransportKind.LAN) {
                            // A separate writer per link caps Wi-Fi at ~2 MiB/s while USB stays free.
                            TimeUnit.NANOSECONDS.sleep(bytes.size * 1_000_000_000L / (2 * mib))
                        }
                        synchronized(lock) {
                            var from = 0
                            val range = active[frame.streamId] ?: run {
                                val header = java.nio.ByteBuffer.wrap(bytes)
                                val pos = header.long.toInt()
                                val end = pos + header.int
                                from = 12
                                Range(pos, end).also { active[frame.streamId] = it }
                            }
                            bytes.copyInto(received, range.pos, from)
                            val end = range.pos + bytes.size - from
                            completed.set(range.pos, end)
                            if (slowDisk) maxOutstanding = maxOf(maxOutstanding, completed.cardinality() - diskWritten)
                            range.pos = end
                            if (end == range.end) active.remove(frame.streamId)
                            if (kind == TransportKind.LAN) wifiBytes += bytes.size
                            else wifiAtLastUsb = wifiBytes
                        }
                    }
                    FrameType.REQ -> {
                        val request = org.json.JSONObject(frame.payload.toString(Charsets.UTF_8))
                        val response = when (request.getString("op")) {
                            "offer" -> org.json.JSONObject().put("status", "accepted")
                                .put("window", 262144).put("multipath", true).put("chunk_size", mib)
                                .apply { if (slowDisk) put("receiver_window", diskWindow) }
                            "progress" -> synchronized(lock) {
                                progressQueries++
                                diskWritten = minOf(completed.cardinality(), diskWritten + diskWindow / 2)
                                org.json.JSONObject().put("status", "receiving").put("bytes", diskWritten)
                            }
                            "commit" -> synchronized(lock) {
                                val count = completed.cardinality()
                                if (count != received.size) {
                                    org.json.JSONObject().put("status", "receiving").put("bytes", count)
                                } else {
                                    org.json.JSONObject().put("status", "saved").put("id", request.getString("id"))
                                        .put("name", "upload.bin").put("size", count).put("sha256", request.getString("sha256"))
                                }
                            }
                            else -> org.json.JSONObject().put("status", "cancelled")
                        }
                        val route = RouteHeader(src = "pc", dst = testIdentity().peerId, ch = channel)
                        conn.pushFromHub(Frame.withJsonHeader(FrameType.RESP, route.toJsonString(),
                            response.toString().toByteArray(), reqId = frame.reqId).withSeq(replySeq.incrementAndGet()))
                    }
                    else -> Unit
                }
                if (frame.hasSeq) conn.pushFromHub(Frame.ack(frame.seq, frame.streamId))
            }
            return conn
        }

        val usb = makePeer(TransportKind.ADB)
        val lan = makePeer(TransportKind.LAN)
        val session = SessionManager(testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(StaticTransport(TransportKind.ADB, usb), StaticTransport(TransportKind.LAN, lan)))
        val file = java.io.File.createTempFile("connekt-upload", ".bin").apply { writeBytes(sourceBytes) }
        session.start()
        try {
            assertEquals(FrameType.HELLO, usb.pollToHub()?.type)
            usb.pushFromHub(multipathHelloAck(false))
            withTimeout(3000) { while (session.connection.paths.size != 1) delay(5) }
            assertEquals(FrameType.HELLO, lan.pollToHub()?.type)
            lan.pushFromHub(multipathHelloAck(true))
            withTimeout(3000) { while (session.connection.paths.size != 2) delay(5) }
            val receipt = withTimeout(15_000) {
                dev.mobra.connekt.internal.FileTransfers(session).send(
                    "upload", "pc", file, null, "upload.bin", null, 10_000, null)
            }
            assertEquals(sourceBytes.size.toLong(), receipt.size)
            synchronized(lock) {
                assertTrue(sourceBytes.contentEquals(received))
                assertTrue("Wi-Fi must carry file data", wifiBytes > 0)
                if (slowDisk) {
                    println("Pending receiver write: $maxOutstanding bytes, credit $diskWindow")
                    assertTrue("Unwritten bytes reached $maxOutstanding", maxOutstanding <= diskWindow)
                    assertTrue(progressQueries > 1)
                } else {
                    val tail = wifiBytes - wifiAtLastUsb
                    println("Slow Wi-Fi upload: $wifiBytes bytes on Wi-Fi, $tail after USB finished")
                    assertTrue("Wi-Fi had $tail bytes left after USB finished ($wifiBytes total)", tail <= mib)
                }
            }
        } finally {
            session.stop()
            file.delete()
        }
        Unit
    }

    @Test fun continuouslyQueuedFileOffersExpireAndReleaseTheSender() = runBlocking {
        lateinit var conn: MockConn
        val attempts = AtomicInteger()
        val responseSequence = AtomicLong()
        conn = MockConn(TransportKind.LAN) { frame ->
            if (frame.type == FrameType.REQ) {
                val request = org.json.JSONObject(frame.payload.toString(Charsets.UTF_8))
                val reply = if (request.getString("op") == "offer") {
                    attempts.incrementAndGet()
                    """{"status":"queued"}"""
                } else """{"status":"cancelled"}"""
                val route = RouteHeader(src = "pc", dst = testIdentity().peerId, ch = "__connekt.file.v1/waiting")
                conn.pushFromHub(Frame.withJsonHeader(FrameType.RESP, route.toJsonString(), reply.toByteArray(),
                    reqId = frame.reqId).withSeq(responseSequence.incrementAndGet()))
            }
        }
        val session = SessionManager(testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(StaticTransport(TransportKind.LAN, conn)))
        val source = java.io.File.createTempFile("connekt-queue", ".bin").apply { writeText("content") }
        session.start()
        try {
            assertEquals(FrameType.HELLO, conn.pollToHub()?.type)
            conn.pushFromHub(multipathHelloAck(false))
            withTimeout(2000) { while (!session.isConnected) delay(5) }
            val files = dev.mobra.connekt.internal.FileTransfers(session)
            val failure = withTimeout(3000) { runCatching {
                files.send("waiting", "pc", source, null, null, null, 120, null)
            }.exceptionOrNull() }
            assertTrue(failure is dev.mobra.connekt.ConnektException && failure.code == dev.mobra.connekt.ErrorCode.TIMEOUT)
            assertTrue("Receiver must have replied to multiple offers", attempts.get() >= 3)
        } finally { session.stop(); source.delete() }
    }

    @Test fun peerListAcceptsInlineAndLargePayloadAfterAdvertisingSupport() = runBlocking {
        val conn = MockConn(TransportKind.LAN)
        val session = SessionManager(testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(StaticTransport(TransportKind.LAN, conn)))
        session.start()
        try {
            val hello = conn.pollToHub()!!
            val caps = org.json.JSONObject(hello.headerAsString()).getJSONArray("caps")
            assertTrue((0 until caps.length()).any { caps.getString(it) == "peer_list_payload_v1" })
            conn.pushFromHub(multipathHelloAck(false))
            conn.pushFromHub(Frame(FrameType.PEER_LIST, header = """{"peers":[{"peer_id":"legacy"}]}""".toByteArray()))
            withTimeout(2000) { while (session.peers.value.singleOrNull()?.peerId != "legacy") delay(5) }
            val rows = (0 until 4000).joinToString(",") { """{"peer_id":"peer-$it"}""" }
            val body = """{"peers":[$rows]}""".toByteArray()
            assertTrue(body.size > 65535)
            conn.pushFromHub(Frame(FrameType.PEER_LIST, header = """{"body":"peers_json_v1"}""".toByteArray(), payload = body))
            withTimeout(3000) { while (session.peers.value.size != 4000) delay(5) }
            assertEquals("peer-3999", session.peers.value.last().peerId)
        } finally { session.stop() }
    }

    @Test fun lastMultipathLinkCanRecoverFromStalledBusinessAcksDespitePongs() = runBlocking {
        val conn = MockConn(TransportKind.LAN)
        val session = SessionManager(testIdentity(),
            ConnektConfig(advanced = AdvancedConfig(logger = silentLogger, ackStallTimeoutMs = 100,
                readTimeoutMs = 400)), listOf(StaticTransport(TransportKind.LAN, conn)))
        session.start()
        try {
            assertEquals(FrameType.HELLO, conn.pollToHub()?.type)
            conn.pushFromHub(multipathHelloAck(false))
            withTimeout(2000) { while (!session.isConnected) delay(10) }
            session.send("pc", "no-ack", byteArrayOf(1))
            withTimeout(2500) {
                while (session.isConnected) {
                    conn.pushFromHub(Frame(FrameType.PONG))
                    delay(30)
                }
            }
        } finally { session.stop() }
    }

    @Test fun slowMessageListenerDoesNotHoldTheOtherPathsRequest() = runBlocking {
        val usb = MockConn(TransportKind.ADB)
        val lan = MockConn(TransportKind.LAN)
        val session = SessionManager(testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(StaticTransport(TransportKind.ADB, usb), StaticTransport(TransportKind.LAN, lan)))
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
        session.onMessage("slow") { started.countDown(); release.await(4, TimeUnit.SECONDS) }
        session.onRequest("fast") { Payload.of("ok") }
        session.start()
        try {
            assertEquals(FrameType.HELLO, usb.pollToHub()?.type)
            usb.pushFromHub(multipathHelloAck(false))
            withTimeout(2000) { while (!session.isConnected) delay(5) }
            assertEquals(FrameType.HELLO, lan.pollToHub()?.type)
            lan.pushFromHub(multipathHelloAck(true))
            withTimeout(2000) { while (session.connection.paths.size != 2) delay(5) }
            usb.pushFromHub(Frame.withJsonHeader(FrameType.DATA, """{"src":"pc","ch":"slow"}""").withSeq(1))
            assertTrue(started.await(2, TimeUnit.SECONDS))
            lan.pushFromHub(Frame.withJsonHeader(FrameType.REQ, """{"src":"pc","ch":"fast"}""", reqId = 10).withSeq(2))
            withTimeout(2000) {
                while ((usb.outbound + lan.outbound).none { it.type == FrameType.RESP && it.reqId == 10 }) delay(5)
            }
        } finally { release.countDown(); session.stop() }
    }

    @Test fun blockedLinkLetsFileTrafficThroughBeforeAQueuedMessageBurstFinishes() = runBlocking {
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
        val usb = MockConn(TransportKind.ADB) { frame ->
            if (frame.type == FrameType.DATA && started.count > 0) {
                started.countDown()
                release.await(4, TimeUnit.SECONDS)
            }
        }
        val session = SessionManager(testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(StaticTransport(TransportKind.ADB, usb)))
        session.start()
        try {
            assertEquals(FrameType.HELLO, usb.pollToHub()?.type)
            usb.pushFromHub(multipathHelloAck(false))
            withTimeout(2000) { while (!session.isConnected) delay(5) }
            session.send("pc", "first", byteArrayOf(1))
            assertTrue(started.await(2, TimeUnit.SECONDS))
            val stream = session.openStream("pc", "file", emptyMap())
            stream.write(byteArrayOf(42))
            repeat(48) { session.send("pc", "backlog", byteArrayOf(it.toByte())) }
            release.countDown()
            withTimeout(2000) { while (usb.outbound.count { it.type == FrameType.DATA } < 49) delay(5) }
            val frames = usb.outbound.toList()
            assertTrue(frames.indexOfFirst { it.type == FrameType.STREAM_CHUNK } in 1 until
                frames.indexOfLast { it.type == FrameType.DATA })
        } finally { release.countDown(); session.stop() }
    }

    @Test fun namedInstancesKeepTheDeviceIdAndAStableSeparateAddress() {
        val base = testIdentity()
        val a = dev.mobra.connekt.internal.IdentityStore.forInstance(base, "first")
        val b = dev.mobra.connekt.internal.IdentityStore.forInstance(base, "second")
        assertEquals(base.deviceId, a.deviceId)
        assertTrue(a.peerId != base.peerId && b.peerId != a.peerId)
        assertEquals(a, dev.mobra.connekt.internal.IdentityStore.forInstance(base,"first"))
    }

    @Test fun sendBudgetRejectsExcessPendingPayloadAndReleasesAfterWrite() = runBlocking {
        val blocked = CountDownLatch(1)
        val release = CountDownLatch(1)
        val conn = MockConn(TransportKind.ADB) { frame ->
            if (frame.type == FrameType.DATA && blocked.count > 0) {
                blocked.countDown()
                release.await(4, TimeUnit.SECONDS)
            }
        }
        val sm = SessionManager(testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(StaticTransport(TransportKind.ADB, conn)))
        sm.start()
        try {
            assertEquals(FrameType.HELLO, conn.pollToHub()?.type)
            conn.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK,"""{"accepted_peer_id":"mp-dev/com.demo.mp","hub_id":"test"}"""))
            withTimeout(2000) { while (!sm.isConnected) delay(5) }
            val inFlight = async(Dispatchers.IO) { sm.send("pc","first",ByteArray(ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN)) }
            assertTrue(blocked.await(2, TimeUnit.SECONDS))
            val error = runCatching { sm.send("pc","second",byteArrayOf(1)) }.exceptionOrNull()
            assertEquals(dev.mobra.connekt.ErrorCode.QUEUE_FULL, (error as? dev.mobra.connekt.ConnektException)?.code)
            release.countDown()
            inFlight.await()
            sm.send("pc","third",byteArrayOf(2))
        } finally { release.countDown(); sm.stop() }
    }

    @Test fun linkProfilerMapsAndSeparatesCustomPhysicalGroups() {
        val profiler = LinkProfiler()
        val radioA = MockConn(TransportKind("radio-a"), customPhysicalGroup = "radio-a")
        val radioB = MockConn(TransportKind("radio-b"), customPhysicalGroup = "radio-b")
        val radioShared = MockConn(TransportKind("radio-c"), customPhysicalGroup = "radio-a")
        val defaultCustom = MockConn(TransportKind("raw"))
        val spoofUsb = MockConn(TransportKind("spoof"), customPhysicalGroup = "usb")
        val now = 1_000_000_000L

        for (conn in listOf(radioA, radioB, radioShared, defaultCustom, spoofUsb)) {
            profiler.addLink(conn, AtomicLong(0L), now)
        }
        val groups = profiler.pathInfos(nowNanos = now).associate { it.transport to it.group }
        assertEquals("custom:radio-a", groups["radio-a"])
        assertEquals("custom:radio-b", groups["radio-b"])
        assertEquals("custom:radio-a", groups["radio-c"])
        assertEquals("custom", groups["raw"])
        assertEquals("custom:usb", groups["spoof"])
        assertEquals(2, profiler.groupConnections("custom:radio-a").size)
        assertEquals(1, profiler.groupConnections("custom:radio-b").size)
        assertTrue(profiler.groupConnections("usb").isEmpty())
    }
}
