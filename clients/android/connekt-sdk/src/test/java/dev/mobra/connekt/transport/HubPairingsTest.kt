package dev.mobra.connekt.transport

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.NoopConnektLogger
import dev.mobra.connekt.Transport
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.TransportKind
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.internal.HubPairing
import dev.mobra.connekt.internal.HubPairings
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.nio.file.Files

class HubPairingsTest {
    @Test fun appSuppliedTransportLabeledAdbCannotEnrollOrAskForAnInstallationSignature() {
        val dir = Files.createTempDirectory("connekt-custom-usb").toFile()
        val pairings = HubPairings.open(dir, "group", "dev/app")
        val outgoing = ArrayBlockingQueue<Frame>(3)
        val closed = CountDownLatch(1)
        val custom = object : FrameTransportClient {
            override val kind = TransportKind.ADB
            override suspend fun connect(): FrameConnection = object : FrameConnection {
                override val transport = kind
                override fun writeFrame(frame: Frame) { outgoing.offer(frame) }
                override fun readFrame() = Frame.withJsonHeader(FrameType.HELLO_ACK, JSONObject()
                    .put("accepted_peer_id", "dev/app").put("app_id", "group").put("wired_usb", true)
                    .put("pairing", HubPairing("aa".repeat(32), "aa".repeat(32), "cd".repeat(32), emptyList()).json())
                    .toString())
                override fun close() { closed.countDown() }
            }
        }
        val session = SessionManager(LocalIdentity("dev/app", "dev", "app", "App", "app", 1, "phone", "model", "17"),
            ConnektConfig(appId = "group", advanced = AdvancedConfig(logger = NoopConnektLogger)), listOf(custom), pairings = pairings)
        try {
            session.start()
            val hello = JSONObject(outgoing.poll(3, TimeUnit.SECONDS)!!.headerAsString())
            assertFalse(hello.has("pairing_public_key"))
            assertFalse(hello.has("pairing_token"))
            assertTrue(closed.await(3, TimeUnit.SECONDS))
            assertTrue(pairings.all().isEmpty())
            assertFalse(session.isConnected)
        } finally {
            session.stop()
            dir.deleteRecursively()
        }
    }

    @Test fun wiredIdentitySignsOnlyTheSpecifiedHubAndChallenge() {
        val root = Files.createTempDirectory("connekt-sign").toFile()
        try {
            val signer = HubPairings.open(root, "prod", "phone/app").wiredIdentity
            val point = signer.publicKey
            val ec = java.security.AlgorithmParameters.getInstance("EC").apply {
                init(java.security.spec.ECGenParameterSpec("secp256r1"))
            }.getParameterSpec(java.security.spec.ECParameterSpec::class.java)
            val publicSpec = java.security.spec.ECPublicKeySpec(java.security.spec.ECPoint(
                point.substring(2, 66).toBigInteger(16), point.substring(66).toBigInteger(16)), ec)
            val key = java.security.KeyFactory.getInstance("EC").generatePublic(publicSpec)
            val hub = "19".repeat(32)
            val challenge = "d0".repeat(32)
            val signature = signer.sign(hub, challenge).chunked(2).map { it.toInt(16).toByte() }.toByteArray()
            fun verifies(h: String, c: String) = java.security.Signature.getInstance("SHA256withECDSA").run {
                initVerify(key)
                update("Connekt USB pairing v1\n$h\n$c".toByteArray(Charsets.UTF_8))
                verify(signature)
            }
            assertTrue(verifies(hub, challenge))
            assertFalse(verifies(challenge, challenge))
            assertFalse(verifies(hub, hub))
            assertTrue(runCatching { signer.sign(hub, "invalid") }.isFailure)
        } finally {
            root.deleteRecursively()
        }
    }

    @Test fun localNetworkGrantOnlyAffectsWirelessAndIsCheckedAgainAfterPermissionChanges() {
        val identity = LocalIdentity("device/app", "device", "app", "App", "app", 1, "phone", "model", "17")
        var granted = false
        val client = SessionManager(identity, ConnektConfig(), emptyList(), localNetworkAllowed = { granted })
        assertEquals("LOCAL_NETWORK_PERMISSION_REQUIRED", client.connection.reason)
        assertEquals(listOf("lan"), client.connection.blocked)
        granted = true
        assertTrue(client.connection.blocked.isEmpty())
        granted = false
        assertEquals(listOf("lan"), client.connection.blocked)
        val usb = SessionManager(identity, ConnektConfig(transports = listOf(Transport.USB)),
            emptyList(), localNetworkAllowed = { false })
        assertNotEquals("LOCAL_NETWORK_PERMISSION_REQUIRED", usb.connection.reason)
    }

    @Test fun persistsAndScopesTrustToTheApplicationPeer() {
        val dir = Files.createTempDirectory("connekt-pairings").toFile()
        val restored = Files.createTempDirectory("connekt-pairings-reopened").toFile()
        try {
            val store = HubPairings.open(dir, "group", "device/app")
            val pair = HubPairing("stable", "0a".repeat(32), "23".repeat(32), listOf("wss://10.0.0.2:3214/ws"))
            assertNull(store.signerForUsb(allowLan = false))
            val publicKey = store.wiredIdentity.publicKey
            assertTrue(Regex("04[0-9a-f]{128}").matches(publicKey))
            assertTrue(publicKey != HubPairings.open(dir, "other", "device/app").wiredIdentity.publicKey)
            assertTrue(store.remember(pair))
            assertFalse(store.remember(pair))
            assertTrue(HubPairings.open(dir, "other", "device/app").all().isEmpty())
            assertTrue(HubPairings.open(dir, "group", "device/other").all().isEmpty())
            dir.copyRecursively(restored, overwrite = true)
            val reopened = HubPairings.open(restored, "group", "device/app")
            assertTrue(publicKey == reopened.wiredIdentity.publicKey)
            val copy = reopened.all().single()
            assertEquals(publicKey, reopened.signerForUsb(allowLan = false)?.publicKey)
            val pendingUsbHandshake = reopened.revision()
            assertTrue(reopened.forget(pair.id))
            assertFalse(reopened.remember(pair, pendingUsbHandshake))
            assertTrue(reopened.all().isEmpty())
            assertTrue(reopened.remember(pair, reopened.revision()))
            assertTrue(publicKey == reopened.wiredIdentity.publicKey)
            assertEquals(pair.id, copy.id)
            assertEquals(pair.pin, copy.pin)
            assertEquals(pair.urls, copy.urls)
            assertTrue(copy.token == pair.token)
            assertNull(HubPairing.parse(pair.json().put("token", "wrong-size")))
            assertNull(HubPairing.parse(pair.json().put("tls_sha256", JSONObject.NULL)))
        } finally {
            dir.deleteRecursively()
            restored.deleteRecursively()
        }
    }

    @Test fun automaticDiscoveryRequiresWiredTrustEvenForCachedOrLoopbackUrls() = runBlocking {
        val client = LanWsTransportClient(candidateUrlsProvider = { listOf("ws://127.0.0.1:1000/ws") })
        assertEquals("Connect this app over USB to pair with a Hub", runCatching { client.connect() }.exceptionOrNull()?.message)
        val optionalNoDiscovery = LanWsTransportClient(
            enableUdpDiscovery = false,
            candidateUrlsProvider = { emptyList() },
            pairingRequired = false,
        )
        assertTrue(runCatching { optionalNoDiscovery.connect() }.isFailure)
        for (url in listOf("ws://192.168.0.1/ws", "ws://127.0.0.1.example/ws", "ws://127.0.0.1@10.0.0.1/ws")) {
            assertFalse(HubPairing.isPairedUrl(url))
        }
    }
}
