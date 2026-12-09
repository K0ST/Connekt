package dev.mobra.connekt.internal

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class CpaceX25519Test {
    private fun hex32(hex: String): ByteArray = CpaceX25519.decodeHex(hex, 32)!!

    @Test
    fun rfc7748VectorsMatchExactly() {
        val out1 = CpaceX25519.x25519(
            hex32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
            hex32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"),
        )
        assertEquals(
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552",
            CpaceX25519.encodeHex(out1),
        )

        val base = hex32("0900000000000000000000000000000000000000000000000000000000000000")
        val alicePriv = hex32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
        val bobPriv = hex32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
        val alicePub = CpaceX25519.x25519(alicePriv, base)
        val bobPub = CpaceX25519.x25519(bobPriv, base)
        assertEquals(
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a",
            CpaceX25519.encodeHex(alicePub),
        )
        assertEquals(
            "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f",
            CpaceX25519.encodeHex(bobPub),
        )
        val shared = CpaceX25519.x25519(alicePriv, bobPub)
        assertEquals(
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742",
            CpaceX25519.encodeHex(shared),
        )
    }

    @Test
    fun cpaceAndSasMatchRustGoldenVectorsByteForByte() {
        val appId = "demo"
        val tlsHub = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        val clientNonce = "11111111111111111111111111111111"
        val hubNonce = "22222222222222222222222222222222"
        val clientPub = "04" + "ab".repeat(64)

        val sid = CpaceX25519.computeSid(appId, clientNonce, hubNonce)
        val g = CpaceX25519.deriveGenerator("482915", tlsHub, sid)
        val yaScalar = hex32("101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f")
        val ybScalar = hex32("303132333435363738393a3b3c3d3e3f404142434445464748494a4b4c4d4e4f")

        val ya = CpaceX25519.x25519(yaScalar, g)
        val yb = CpaceX25519.x25519(ybScalar, g)
        val k = CpaceX25519.x25519(yaScalar, yb)
        val isk = CpaceX25519.deriveIsk(k, ya, yb, tlsHub, sid, clientPub)
        val macC = CpaceX25519.confirmMac(isk, "client-confirm")
        val macH = CpaceX25519.confirmMac(isk, "hub-confirm")

        assertEquals("ffb1876f376a6048ee2b033017892311f718af5b0db8346ce1303e6f378c8986", CpaceX25519.encodeHex(sid))
        assertEquals("a1afc1021f62df51e7ea013d434e309f068bd1b5aca9b8358b8c8abd4883ae32", CpaceX25519.encodeHex(g))
        assertEquals("0e2ef5f14f02fc70ba68720c2f65648da5c6502d2f692ca0ed8a026d8fd1db4d", CpaceX25519.encodeHex(ya))
        assertEquals("50f878e6ff1fe2d94924cb619da386b98321a7a32e0412007a2b05c904d1e145", CpaceX25519.encodeHex(yb))
        assertEquals("6bf7c6bbf2380f8ff4f1e00e0ac03f3ee72a79a73377a0386e6662f50f01434e", CpaceX25519.encodeHex(k))
        assertEquals("34918fa5810fe78b5ceeeee4f40040c8b7e066c96c7a3460d58c4b022ac942f3", CpaceX25519.encodeHex(macC))
        assertEquals("c63c3a01ae1a6a1e8b9ae45a8d2a4af9d99ab95d5ef639c4a9411727190a88b1", CpaceX25519.encodeHex(macH))
        assertFalse(CpaceX25519.isAllZero(k))
        assertNotEquals(CpaceX25519.encodeHex(macC), CpaceX25519.encodeHex(macH))

        val sas = CpaceX25519.approvalSas(tlsHub, clientPub, "aa".repeat(32), "bb".repeat(32))
        assertEquals("135434", sas)
    }

    @Test
    fun qrPayloadAndShortCodeParsing() {
        val hubId = "0123456789abcdef".repeat(4)
        val secret = "fedcba9876543210".repeat(2)
        val uri = "connekt://pair?v=1&h=$hubId&s=$secret&u=wss%3A%2F%2F192.168.1.10%3A54321%2Fws&a=my.app"
        val parsed = WirelessPairingClient.parseQrPayload(uri)
        assertNotNull(parsed)
        assertEquals(hubId, parsed!!.hubId)
        assertEquals(secret, parsed.secret)
        assertEquals(listOf("wss://192.168.1.10:54321/ws"), parsed.urls)
        assertEquals("my.app", parsed.appId)

        assertNull(WirelessPairingClient.parseQrPayload("connekt://pair?v=2&h=$hubId&s=$secret"))
        assertNull(WirelessPairingClient.parseQrPayload("ws://192.168.1.10:9527/ws"))
        assertEquals("482915", WirelessPairingClient.normalizeSixDigitCode("482-915"))
        assertEquals("482915", WirelessPairingClient.normalizeSixDigitCode(" 482 915 "))
        assertNull(WirelessPairingClient.normalizeSixDigitCode("12345"))
        assertNull(WirelessPairingClient.normalizeSixDigitCode("12ab56"))
    }
}
