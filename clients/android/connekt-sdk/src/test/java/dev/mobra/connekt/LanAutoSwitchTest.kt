package dev.mobra.connekt

import dev.mobra.connekt.internal.LanEndpointStore
import dev.mobra.connekt.protocol.HelloAckHeader
import dev.mobra.connekt.transport.DiscoveredHub
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LanAutoSwitchTest {

    @Test
    fun parsesHelloAckLanUrlsAndIgnoresInvalidOnes() {
        val json = """
            {
              "hub_id": "pc",
              "hub_version": "0.1.0",
              "accepted_peer_id": "dev1/com.example",
              "heartbeat_interval_ms": 10000,
              "lan_urls": [
                "ws://192.168.50.187:9527/ws",
                "http://invalid.example",
                "wss://relay.example/ws"
              ]
            }
        """.trimIndent()

        val ack = HelloAckHeader.fromJsonString(json)
        assertEquals(
            listOf("ws://192.168.50.187:9527/ws", "wss://relay.example/ws"),
            ack.lanUrls,
        )
    }

    @Test
    fun parsesDiscoveryBeaconWithLanUrlsAndDeduplicatesCandidates() {
        val payload = """
            {
              "magic": "connekt",
              "version": 1,
              "ws_port": 9527,
              "hub_name": "DevMac",
              "lan_urls": ["ws://192.168.50.187:9527/ws", "ws://10.0.0.5:9527/ws"]
            }
        """.trimIndent()

        val hub = DiscoveredHub.parseBeacon(payload, "192.168.50.187")
        assertNotNull(hub)
        assertEquals(
            listOf("ws://192.168.50.187:9527/ws", "ws://10.0.0.5:9527/ws"),
            hub!!.candidateWsUrls("/ws"),
        )
    }

    @Test
    fun endpointStoreOrdersPromotesAndCapsUrls() {
        val store = LanEndpointStore(context = null, persist = false)
        assertTrue(store.remember(listOf("ws://192.168.1.10:9527/ws", "ws://10.0.0.2:9527/ws")))
        assertEquals(
            listOf("ws://192.168.1.10:9527/ws", "ws://10.0.0.2:9527/ws"),
            store.load(),
        )

        store.promote("ws://10.0.0.2:9527/ws")
        assertEquals(
            listOf("ws://10.0.0.2:9527/ws", "ws://192.168.1.10:9527/ws"),
            store.load(),
        )

        store.clear()
        assertTrue(store.load().isEmpty())
    }
}
