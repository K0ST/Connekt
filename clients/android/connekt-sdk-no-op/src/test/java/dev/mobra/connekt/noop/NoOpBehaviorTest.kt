package dev.mobra.connekt.noop

import dev.mobra.connekt.Connekt
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.ConnectionState
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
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
