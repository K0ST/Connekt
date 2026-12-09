package dev.mobra.connekt.transport

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.LanConfig
import dev.mobra.connekt.PairingConfig
import dev.mobra.connekt.PairingMode
import dev.mobra.connekt.Transport
import dev.mobra.connekt.internal.LanEndpointStore
import dev.mobra.connekt.shouldStartLanImmediately
import dev.mobra.connekt.protocol.HelloAckHeader
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LanAutoSwitchTest {

    @Test
    fun lanStartsOnlyWhenAllowedAndAppIdDerivesExpectedUsbPort() {
        val usbOnly = ConnektConfig(transports = listOf(Transport.USB))
        assertFalse(usbOnly.shouldStartLanImmediately)
        assertTrue(ConnektConfig().shouldStartLanImmediately)
        assertTrue(ConnektConfig(transports = listOf(Transport.LAN)).shouldStartLanImmediately)
        assertTrue(
            ConnektConfig(
                lan = LanConfig(url = "ws://host/ws"),
                pairing = PairingConfig(mode = PairingMode.OPTIONAL),
            ).shouldStartLanImmediately,
        )
        assertEquals(19527, ConnektConfig().effectiveAdbPort)
        assertEquals(63153, ConnektConfig(appId = "  com.example.a  ").effectiveAdbPort)
        assertEquals(36962, ConnektConfig(appId = "com.example.b").effectiveAdbPort)
        assertEquals(30945, ConnektConfig(appId = "\u4f60\u597d").effectiveAdbPort)
        assertEquals(
            19527,
            ConnektConfig(appId = "com.example.a", advanced = AdvancedConfig(adbReversePort = 19527)).effectiveAdbPort,
        )
    }

    @Test
    fun discoveryProbesAndBeaconsStayWithinTheConfiguredAppId() {
        val host = "192.168.1.10"
        val legacy = """{"magic":"connekt","version":1,"ws_port":9527}"""
        val named = JSONObject(legacy).put("app_id", "com.example.a").toString()
        assertNotNull(DiscoveredHub.parseBeacon(legacy, host))
        assertNull(DiscoveredHub.parseBeacon(named, host))
        assertNull(DiscoveredHub.parseBeacon(legacy, host, "com.example.a"))
        assertNull(DiscoveredHub.parseBeacon(named, host, "com.example.b"))
        assertNotNull(DiscoveredHub.parseBeacon(named, host, "com.example.a"))
        val invalid = JSONObject(legacy).put("app_id", 123).toString()
        assertNull(DiscoveredHub.parseBeacon(invalid, host, "123"))
        assertFalse(JSONObject(LanWsTransportClient.probePayload("")).has("app_id"))
        val probe = JSONObject(LanWsTransportClient.probePayload("com.example.a"))
        assertEquals("discover", probe.getString("kind"))
        assertEquals("com.example.a", probe.getString("app_id"))
    }

    @Test
    fun lanCacheKeepsTheLegacyKeyAndSeparatesNamedProducts() {
        assertEquals("lan_urls", LanEndpointStore.cacheKey(null))
        assertEquals("lan_urls", LanEndpointStore.cacheKey("  "))
        assertNotEquals(LanEndpointStore.cacheKey("a"), LanEndpointStore.cacheKey("b"))
        assertEquals(LanEndpointStore.cacheKey("a"), LanEndpointStore.cacheKey(" a "))
        val store = LanEndpointStore(persist = false, appId = "a")
        store.remember(listOf("ws://a/ws", "ws://b/ws"))
        store.forget("ws://a/ws")
        assertEquals(listOf("ws://b/ws"), store.load())
    }

    @Test
    fun parsesHelloAckLanUrlsAndIgnoresInvalidOnes() {
        val json = """
            {
              "hub_id": "pc",
              "hub_version": "0.1.0",
              "accepted_peer_id": "dev1/com.example",
              "heartbeat_interval_ms": 10000,
              "lan_urls": [
                "ws://192.168.1.10:9527/ws",
                "http://invalid.example",
                "wss://relay.example/ws"
              ]
            }
        """.trimIndent()

        val ack = HelloAckHeader.fromJsonString(json)
        assertEquals(
            listOf("ws://192.168.1.10:9527/ws", "wss://relay.example/ws"),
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
              "lan_urls": ["ws://192.168.1.10:9527/ws", "ws://10.0.0.5:9527/ws"]
            }
        """.trimIndent()

        val hub = DiscoveredHub.parseBeacon(payload, "192.168.1.10")
        assertNotNull(hub)
        assertEquals(
            listOf("ws://192.168.1.10:9527/ws", "ws://10.0.0.5:9527/ws"),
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
