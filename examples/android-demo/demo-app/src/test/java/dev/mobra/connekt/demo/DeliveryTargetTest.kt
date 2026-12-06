package dev.mobra.connekt.demo

import dev.mobra.connekt.Target
import dev.mobra.connekt.demo.ui.deliveryTarget
import dev.mobra.connekt.protocol.PeerInfo
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DeliveryTargetTest {
    @Test
    fun losingTheSelectedPeerNeverRedirectsToAnotherTarget() {
        val phone = PeerInfo.fromJson(JSONObject("""{"peer_id":"phone","transports":["adb"]}"""))
        assertEquals("phone", deliveryTarget("phone", listOf(phone)))
        assertNull(deliveryTarget("phone", emptyList()))
        assertNull(deliveryTarget("phone", listOf(phone.copy(transports = emptyList()))))
        assertNull(deliveryTarget("phone", listOf(phone.copy(peerId = "another"))))
        assertEquals(Target.ALL, deliveryTarget(Target.ALL, emptyList()))
        assertEquals(Target.PC, deliveryTarget(Target.PC, emptyList()))
    }
}
