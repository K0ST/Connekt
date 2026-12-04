package com.adbcom.sdk.protocol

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

        val decoded = RouteHeader.fromJsonString(json)
        assertEquals("devA/app", decoded.src)
        assertEquals("", decoded.dst)
        assertEquals("notice", decoded.ch)
        assertEquals(targets, decoded.dsts)
    }
}
