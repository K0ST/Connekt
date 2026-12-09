package dev.mobra.connekt.noop

import dev.mobra.connekt.Connekt
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.FileResult
import dev.mobra.connekt.FileSendOptions
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.ConnectionState
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.File
import java.util.concurrent.atomic.AtomicReference

/**
 * Runtime behavior tests specific to `connekt-client-no-op`, paired with the shared
 * [dev.mobra.connekt.parity.PublicApiParityContractTest] compile-time contract (Issue C3 / P1).
 */
class NoOpBehaviorTest {

    @Test
    fun noOpFacadePerformsZeroNetworkingAndFailsRequestsCleanly() = runBlocking {
        assertEquals("noop", Connekt.peerId)
        assertFalse(Connekt.isConnected)
        assertEquals(ConnectionState.Disconnected, Connekt.state.value)
        assertTrue(Connekt.peers.value.isEmpty())
        assertNotNull(ConnektClient.getInstance())

        val ch = Connekt.channel("telemetry")
        assertFalse(ch.post("hello"))
        assertFalse(ch.postTo(listOf("a", "b"), Payload.of("hello")))

        // send() is a clean no-op in release stub.
        ch.send("hello")
        ch.sendTo(listOf("a", "b"), Payload.of("hello"))
        ch.sendTo("a", "hello")
        ch.broadcast("hello")

        val inert = ch.onFile { fail("no-op receiver called") }
        inert.cancel()
        val dummyFile = File("not-opened.bin")
        try {
            ch.sendFile(dummyFile)
            fail("no-op send must not claim a save")
        } catch (e: ConnektException) {
            assertEquals(ErrorCode.PEER_OFFLINE, e.code)
        }
        try {
            ch.sendFile(dummyFile, FileSendOptions(maxBytesPerSec = 65_536L))
            fail("no-op options send must not claim a save")
        } catch (e: ConnektException) {
            assertEquals(ErrorCode.PEER_OFFLINE, e.code)
        }
        try {
            ch.sendFileTo("peer-1", dummyFile, FileSendOptions(name = "a.bin"))
            fail("no-op sendFileTo(String) must report PEER_OFFLINE")
        } catch (e: ConnektException) {
            assertEquals(ErrorCode.PEER_OFFLINE, e.code)
        }

        // Multi-peer sendFileTo returns one failed FileResult per distinct peer in first-seen order.
        val multiResults = ch.sendFileTo(listOf("peer-a", "peer-b", "peer-a"), dummyFile)
        assertEquals(listOf("peer-a", "peer-b"), multiResults.map { it.peerId })
        for (res in multiResults) {
            assertEquals(FileResult.STATUS_FAILED, res.status)
            assertNull(res.receipt)
            assertEquals(ErrorCode.PEER_OFFLINE, res.error?.code)
        }
        val multiOptResults = ch.sendFileTo(listOf("peer-c"), dummyFile, FileSendOptions(timeoutMs = 5_000L))
        assertEquals(1, multiOptResults.size)
        assertEquals("peer-c", multiOptResults[0].peerId)
        assertEquals(FileResult.STATUS_FAILED, multiOptResults[0].status)
        assertEquals(ErrorCode.PEER_OFFLINE, multiOptResults[0].error?.code)

        // broadcastFile matches offline real SDK behavior: failed FileResult for Target.PC.
        val broadcastResults = ch.broadcastFile(dummyFile)
        assertEquals(1, broadcastResults.size)
        assertEquals(Target.PC, broadcastResults[0].peerId)
        assertEquals(FileResult.STATUS_FAILED, broadcastResults[0].status)
        assertEquals(ErrorCode.PEER_OFFLINE, broadcastResults[0].error?.code)
        val broadcastOptResults = ch.broadcastFile(dummyFile, FileSendOptions(maxBytesPerSec = 0L))
        assertEquals(1, broadcastOptResults.size)
        assertEquals(Target.PC, broadcastOptResults[0].peerId)
        assertEquals(FileResult.STATUS_FAILED, broadcastOptResults[0].status)
        assertEquals(ErrorCode.PEER_OFFLINE, broadcastOptResults[0].error?.code)

        // Wireless pairing helpers behave cleanly in no-op.
        assertTrue(Connekt.discoverHubs().isEmpty())
        try {
            Connekt.pairWithCode("123456")
            fail("Expected ConnektException(PEER_OFFLINE)")
        } catch (e: ConnektException) {
            assertEquals(ErrorCode.PEER_OFFLINE, e.code)
        }

        // request() & openStream() report PEER_OFFLINE cleanly.
        try {
            ch.request("ping")
            fail("Expected ConnektException(PEER_OFFLINE)")
        } catch (e: ConnektException) {
            assertEquals(ErrorCode.PEER_OFFLINE, e.code)
        }

        try {
            ch.openStream(Target.PC, mapOf("name" to "a.bin"))
            fail("Expected ConnektException(PEER_OFFLINE)")
        } catch (e: ConnektException) {
            assertEquals(ErrorCode.PEER_OFFLINE, e.code)
        }

        val asyncErr = AtomicReference<Throwable?>(null)
        ch.requestAsync(
            data = "ping",
            onSuccess = { fail("No-op requestAsync must not succeed") },
            onError = { asyncErr.set(it) },
        )
        assertEquals(ErrorCode.PEER_OFFLINE, (asyncErr.getAndSet(null) as? ConnektException)?.code)
        val failure = runCatching { ch.requestTo("a") }.exceptionOrNull()
        assertEquals(ErrorCode.PEER_OFFLINE, (failure as? ConnektException)?.code)
        ch.requestToAsync(
            "a", Payload.EMPTY,
            onSuccess = { fail("No-op requestToAsync must not succeed") },
            onError = { asyncErr.set(it) },
        )
        val err = asyncErr.get() as? ConnektException
            ?: throw AssertionError("Expected ConnektException, got ${asyncErr.get()}")
        assertEquals(ErrorCode.PEER_OFFLINE, err.code)
    }
}
