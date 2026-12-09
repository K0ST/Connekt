package dev.mobra.connekt.internal

import android.net.wifi.WifiManager
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.DiscoveredHubInfo
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.PairedHub
import dev.mobra.connekt.PairingMethod
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.LanWsTransportClient
import dev.mobra.connekt.transport.WebSocketFrameConnection
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.IOException
import java.net.URI
import java.net.URLDecoder
import java.security.MessageDigest
import java.security.SecureRandom

internal data class ParsedQrPairing(
    val hubId: String,
    val secret: String,
    val urls: List<String>,
    val appId: String,
)

/**
 * Handles wireless-first pairing flows (QR, 6-digit CPace-X25519 PAKE, and LAN approval SAS)
 * over the Hub's TLS `/pair` endpoint.
 */
internal class WirelessPairingClient(
    private val config: ConnektConfig,
    private val identity: LocalIdentity,
    private val pairings: HubPairings,
    private val multicastLockProvider: (() -> WifiManager.MulticastLock?)? = null,
    private val onPaired: (List<String>) -> Unit = {},
) {
    private val random = SecureRandom()
    private val expectedAppId: String = config.appId.orEmpty().trim()

    suspend fun discoverHubs(timeoutMs: Long = 2_500L): List<DiscoveredHubInfo> = withContext(Dispatchers.IO) {
        if (!config.allowLan) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "LAN transport is disabled in transports")
        }
        val pairedIds = pairings.all().map { it.id }.toSet()
        LanWsTransportClient.discoverAllViaUdp(
            port = config.advanced.lanDiscoveryPort,
            appId = expectedAppId,
            timeoutMs = timeoutMs,
            multicastLockProvider = multicastLockProvider,
        ).map { hub ->
            val methods = buildSet {
                if ("code" in hub.pairingMethods) add(PairingMethod.CODE)
                if ("approval" in hub.pairingMethods) add(PairingMethod.APPROVAL)
            }
            DiscoveredHubInfo(
                hubId = hub.pairingHubId,
                name = hub.hubName,
                urls = hub.candidateWsUrls("/ws").filter(HubPairing::isPairedUrl),
                pairingMethods = methods,
                alreadyPaired = hub.pairingHubId in pairedIds,
            )
        }.sortedWith(compareByDescending<DiscoveredHubInfo> { it.supportsApproval || it.supportsCode }.thenBy { it.name })
    }

    suspend fun pairWithCode(
        codeOrQr: String,
        target: DiscoveredHubInfo? = null,
        timeoutMs: Long = 15_000L,
    ): PairedHub = withContext(Dispatchers.IO) {
        if (!config.allowLan) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "LAN transport is disabled in transports")
        }
        if (PairingMethod.CODE !in config.pairingMethods) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "PairingMethod.CODE is not enabled in pairing.methods")
        }
        val trimmed = codeOrQr.trim()
        if (trimmed.startsWith("connekt://pair", ignoreCase = true)) {
            val qr = parseQrPayload(trimmed)
                ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "Invalid Connekt QR pairing payload")
            if (qr.appId != expectedAppId) {
                throw ConnektException(
                    ErrorCode.INVALID_REQUEST,
                    "APP_ID_MISMATCH: QR code belongs to a different appId ('${qr.appId}')",
                )
            }
            return@withContext pairWithQr(qr, timeoutMs)
        }
        val pin = normalizeSixDigitCode(trimmed)
            ?: throw ConnektException(
                ErrorCode.INVALID_REQUEST,
                "Expected a 6-digit pairing code or connekt://pair QR string",
            )
        return@withContext pairWithShortCode(pin, target, timeoutMs)
    }

    suspend fun requestPairing(
        hub: DiscoveredHubInfo,
        onVerificationCode: ((String) -> Unit)? = null,
        timeoutMs: Long = 65_000L,
    ): PairedHub = withContext(Dispatchers.IO) {
        if (!config.allowLan) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "LAN transport is disabled in transports")
        }
        if (PairingMethod.APPROVAL !in config.pairingMethods) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "PairingMethod.APPROVAL is not enabled in pairing.methods")
        }
        if (hub.urls.isEmpty()) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "Selected Hub has no reachable LAN URLs")
        }
        val revision = pairings.revision()
        val signer = pairings.wiredIdentity
        val pairUrls = hub.urls.map(::toPairUrl).distinct()
        val conn = connectFirst(
            urls = pairUrls,
            pinnedCertificates = null,
            capturePeerCertificate = true,
            connectTimeoutMs = 4_000,
            readTimeoutMs = timeoutMs.coerceIn(5_000L, 120_000L).toInt(),
        )
        try {
            val seenTls = conn.verifiedPin
                ?: throw ConnektException(ErrorCode.INTERNAL_ERROR, "Missing Hub TLS certificate")
            if (hub.hubId.isNotEmpty() && seenTls != hub.hubId) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Hub certificate does not match discovered Hub ID")
            }
            conn.writeText(baseHello("approval", signer.publicKey).toString())

            val commit = readJsonOrThrow(conn)
            if (commit.optString("type") != "pair_commit") {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Unexpected approval response: ${commit.optString("type")}")
            }
            val hubId = commit.optString("pairing_hub_id")
            val commitH = commit.optString("commit_h")
            if (hubId != seenTls || !HEX_64.matches(commitH)) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Invalid approval commitment from Hub")
            }

            val nonceC = CpaceX25519.encodeHex(randomBytes(32))
            val signature = signer.signMessage("Connekt approval v1\n$seenTls\n$commitH\n$nonceC")
            conn.writeText(
                JSONObject()
                    .put("type", "pair_prove")
                    .put("nonce_c", nonceC)
                    .put("signature", signature)
                    .toString(),
            )

            val reveal = readJsonOrThrow(conn)
            if (reveal.optString("type") != "pair_reveal") {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Unexpected approval reveal: ${reveal.optString("type")}")
            }
            val nonceH = reveal.optString("nonce_h")
            if (!HEX_64.matches(nonceH)) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Invalid nonce_h from Hub")
            }
            val recomputedCommit = sha256Hex(nonceH.toByteArray(Charsets.UTF_8))
            if (!CpaceX25519.constantTimeEquals(
                    recomputedCommit.toByteArray(Charsets.US_ASCII),
                    commitH.toByteArray(Charsets.US_ASCII),
                )
            ) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Hub commitment verification failed")
            }

            val sas = CpaceX25519.approvalSas(seenTls, signer.publicKey, nonceH, nonceC)
            runCatching { onVerificationCode?.invoke(sas) }

            val done = readJsonOrThrow(conn)
            if (done.optString("type") != "pair_complete") {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Unexpected completion message")
            }
            return@withContext finalizeOffer(done, seenTls, revision, PairingMethod.APPROVAL)
        } finally {
            conn.close()
        }
    }

    private suspend fun pairWithQr(qr: ParsedQrPairing, timeoutMs: Long): PairedHub {
        val revision = pairings.revision()
        val signer = pairings.wiredIdentity
        val candidateUrls = LinkedHashSet<String>()
        qr.urls.forEach { candidateUrls.add(toPairUrl(it)) }
        if (candidateUrls.isEmpty()) {
            val discovered = discoverHubs(timeoutMs = 2_000L).firstOrNull { it.hubId == qr.hubId }
            discovered?.urls?.forEach { candidateUrls.add(toPairUrl(it)) }
        }
        var conn: WebSocketFrameConnection? = null
        var lastError: Throwable? = null
        if (candidateUrls.isNotEmpty()) {
            try {
                conn = connectFirst(
                    urls = candidateUrls.toList(),
                    pinnedCertificates = setOf(qr.hubId),
                    capturePeerCertificate = false,
                    connectTimeoutMs = 3_000,
                    readTimeoutMs = timeoutMs.coerceIn(5_000L, 60_000L).toInt(),
                )
            } catch (e: Throwable) {
                lastError = e
            }
        }
        if (conn == null && qr.urls.isNotEmpty()) {
            // Fall back to live LAN discovery if the PC's IP changed after QR generation.
            val discovered = discoverHubs(timeoutMs = 2_000L).firstOrNull { it.hubId == qr.hubId }
            val fallbackUrls = discovered?.urls?.map(::toPairUrl)?.filterNot { it in candidateUrls }.orEmpty()
            if (fallbackUrls.isNotEmpty()) {
                conn = connectFirst(
                    urls = fallbackUrls,
                    pinnedCertificates = setOf(qr.hubId),
                    capturePeerCertificate = false,
                    connectTimeoutMs = 3_000,
                    readTimeoutMs = timeoutMs.coerceIn(5_000L, 60_000L).toInt(),
                )
            }
        }
        val activeConn = conn ?: throw (lastError ?: ConnektException(ErrorCode.PEER_OFFLINE, "Could not reach Hub from QR code"))
        try {
            val hello = baseHello("qr", signer.publicKey).put("secret", qr.secret)
            activeConn.writeText(hello.toString())

            val challengeMsg = readJsonOrThrow(activeConn)
            if (challengeMsg.optString("type") != "pair_challenge") {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Unexpected QR challenge response")
            }
            val hubId = challengeMsg.optString("pairing_hub_id")
            val challenge = challengeMsg.optString("challenge")
            if (hubId != qr.hubId || !HEX_64.matches(challenge)) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Invalid QR pairing challenge")
            }

            val signature = signer.signMessage("Connekt wireless pairing v1\n$hubId\n$challenge")
            activeConn.writeText(
                JSONObject()
                    .put("type", "pair_prove")
                    .put("signature", signature)
                    .toString(),
            )

            val done = readJsonOrThrow(activeConn)
            if (done.optString("type") != "pair_complete") {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Unexpected QR completion response")
            }
            return finalizeOffer(done, qr.hubId, revision, PairingMethod.CODE)
        } finally {
            activeConn.close()
        }
    }

    private suspend fun pairWithShortCode(
        pin: String,
        target: DiscoveredHubInfo?,
        timeoutMs: Long,
    ): PairedHub {
        val candidates = if (target != null) {
            listOf(target)
        } else {
            val active = discoverHubs(timeoutMs = 2_500L).filter { it.supportsCode && it.urls.isNotEmpty() }
            if (active.isEmpty()) {
                throw ConnektException(
                    ErrorCode.PEER_OFFLINE,
                    "No Hub on this network currently has an active pairing code",
                )
            }
            if (active.size > MAX_AUTO_CODE_CANDIDATES) {
                throw ConnektException(
                    ErrorCode.INVALID_REQUEST,
                    "Too many Hubs (${active.size}) have active pairing codes; select a target Hub first",
                )
            }
            active
        }

        var lastError: Throwable? = null
        for (hub in candidates) {
            try {
                return pairShortCodeWithHub(pin, hub, timeoutMs)
            } catch (e: ConnektException) {
                lastError = e
                // Only continue scanning other Hubs on code mismatch / inactive code.
                val retryable = e.message.orEmpty().contains("INVALID_PAIRING_CODE") ||
                    e.message.orEmpty().contains("NO_ACTIVE_CODE")
                if (target != null || !retryable) throw e
            } catch (e: Throwable) {
                lastError = e
                if (target != null) throw e
            }
        }
        throw (lastError ?: ConnektException(ErrorCode.INVALID_REQUEST, "Pairing code did not match any Hub"))
    }

    private fun pairShortCodeWithHub(pin: String, hub: DiscoveredHubInfo, timeoutMs: Long): PairedHub {
        val revision = pairings.revision()
        val signer = pairings.wiredIdentity
        val pairUrls = hub.urls.map(::toPairUrl).distinct()
        val conn = connectFirst(
            urls = pairUrls,
            pinnedCertificates = null,
            capturePeerCertificate = true,
            connectTimeoutMs = 3_000,
            readTimeoutMs = timeoutMs.coerceIn(5_000L, 60_000L).toInt(),
        )
        try {
            val seenTls = conn.verifiedPin
                ?: throw ConnektException(ErrorCode.INTERNAL_ERROR, "Missing Hub TLS certificate")
            if (hub.hubId.isNotEmpty() && seenTls != hub.hubId) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Hub certificate does not match discovered Hub ID")
            }
            val clientNonce = CpaceX25519.encodeHex(randomBytes(16))
            conn.writeText(
                baseHello("code", signer.publicKey)
                    .put("client_nonce", clientNonce)
                    .toString(),
            )

            val init = readJsonOrThrow(conn)
            if (init.optString("type") != "pair_pake_init") {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Unexpected PAKE init response")
            }
            val hubId = init.optString("pairing_hub_id")
            val hubNonce = init.optString("hub_nonce")
            val yb = CpaceX25519.decodeHex(init.optString("pake_hub_pub"), 32)
            if (hubId != seenTls || !HEX_32.matches(hubNonce) || yb == null || CpaceX25519.isAllZero(yb)) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Invalid PAKE initialization from Hub")
            }

            val sid = CpaceX25519.computeSid(expectedAppId, clientNonce, hubNonce)
            val sidHex = CpaceX25519.encodeHex(sid)
            val generator = CpaceX25519.deriveGenerator(pin, seenTls, sid)
            val yaScalar = randomBytes(32)
            val ya = CpaceX25519.x25519(yaScalar, generator)
            val sharedK = CpaceX25519.x25519(yaScalar, yb)
            if (CpaceX25519.isAllZero(ya) || CpaceX25519.isAllZero(sharedK)) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "PAKE key exchange failed")
            }

            val isk = CpaceX25519.deriveIsk(sharedK, ya, yb, seenTls, sid, signer.publicKey)
            val clientMacHex = CpaceX25519.encodeHex(CpaceX25519.confirmMac(isk, "client-confirm"))
            val expectedHubMac = CpaceX25519.confirmMac(isk, "hub-confirm")
            val signature = signer.signMessage("Connekt wireless pairing v1\n$seenTls\n$sidHex\n$clientMacHex")

            conn.writeText(
                JSONObject()
                    .put("type", "pair_pake_finish")
                    .put("pake_client_pub", CpaceX25519.encodeHex(ya))
                    .put("client_mac", clientMacHex)
                    .put("signature", signature)
                    .toString(),
            )

            val done = readJsonOrThrow(conn)
            if (done.optString("type") != "pair_complete") {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Unexpected PAKE completion response")
            }
            val hubMacBytes = CpaceX25519.decodeHex(done.optString("hub_mac"), 32)
            if (hubMacBytes == null || !CpaceX25519.constantTimeEquals(hubMacBytes, expectedHubMac)) {
                throw ConnektException(ErrorCode.INTERNAL_ERROR, "Hub PAKE key confirmation failed")
            }
            return finalizeOffer(done, seenTls, revision, PairingMethod.CODE)
        } finally {
            conn.close()
        }
    }

    private fun finalizeOffer(
        done: JSONObject,
        expectedTls: String,
        revision: Long,
        method: PairingMethod,
    ): PairedHub {
        val rawOffer = done.optJSONObject("pairing")
            ?: throw ConnektException(ErrorCode.INTERNAL_ERROR, "Missing pairing offer in pair_complete")
        val pair = HubPairing.parse(rawOffer)
            ?: throw ConnektException(ErrorCode.INTERNAL_ERROR, "Malformed pairing offer from Hub")
        if (pair.id != expectedTls || pair.pin != expectedTls) {
            throw ConnektException(ErrorCode.INTERNAL_ERROR, "Pairing offer does not match verified Hub TLS certificate")
        }
        val toStore = if (config.advanced.rememberLastLanUrl) pair else HubPairing(pair.id, pair.pin, pair.token, emptyList())
        pairings.remember(toStore, revision)
        onPaired(pair.urls)
        return PairedHub(hubId = pair.id, urls = pair.urls, method = method)
    }

    private fun baseHello(method: String, publicKey: String): JSONObject {
        val obj = JSONObject()
            .put("type", "pair_hello")
            .put("version", 1)
            .put("method", method)
            .put("peer_id", identity.peerId)
            .put("device_id", identity.deviceId)
            .put("package_name", identity.packageName)
            .put("app_name", identity.appName)
            .put("process_name", identity.processName)
            .put("platform", "android")
            .put("model", identity.model)
            .put("pairing_public_key", publicKey)
        if (expectedAppId.isNotEmpty()) {
            obj.put("app_id", expectedAppId)
        }
        return obj
    }

    private fun readJsonOrThrow(conn: WebSocketFrameConnection): JSONObject {
        val raw = conn.readText(16 * 1024)
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Pairing connection closed by Hub")
        val obj = runCatching { JSONObject(raw) }.getOrNull()
            ?: throw ConnektException(ErrorCode.INTERNAL_ERROR, "Malformed JSON from Hub during pairing")
        if (obj.optString("type") == "pair_error") {
            val errCode = obj.optString("code", "INTERNAL_ERROR")
            val errMsg = obj.optString("message", "Wireless pairing failed")
            val mapped = when (errCode) {
                "APP_ID_MISMATCH", "INVALID_REQUEST", "INVALID_PAIRING_CODE", "NO_ACTIVE_CODE", "PAIRING_DISABLED" ->
                    ErrorCode.INVALID_REQUEST
                "PAIRING_TIMEOUT" -> ErrorCode.TIMEOUT
                "PAIRING_REJECTED", "PAIRING_COOLDOWN" -> ErrorCode.PERMISSION_DENIED
                else -> ErrorCode.INTERNAL_ERROR
            }
            throw ConnektException(mapped, "$errCode: $errMsg")
        }
        return obj
    }

    private fun connectFirst(
        urls: List<String>,
        pinnedCertificates: Set<String>?,
        capturePeerCertificate: Boolean,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
    ): WebSocketFrameConnection {
        var lastError: Throwable? = null
        for (url in urls) {
            try {
                return WebSocketFrameConnection.connect(
                    url = url,
                    transport = TransportKind.LAN,
                    connectTimeoutMs = connectTimeoutMs,
                    readTimeoutMs = readTimeoutMs,
                    pinnedCertificates = pinnedCertificates,
                    capturePeerCertificate = capturePeerCertificate,
                )
            } catch (e: WebSocketFrameConnection.Companion.HttpUpgradeException) {
                if (e.statusCode == 403) {
                    throw ConnektException(ErrorCode.INVALID_REQUEST, "NO_ACTIVE_CODE: Hub is not accepting wireless pairing right now")
                }
                if (e.statusCode == 429) {
                    throw ConnektException(ErrorCode.INVALID_REQUEST, "PAIRING_BUSY: Hub has too many concurrent pairing attempts")
                }
                lastError = e
            } catch (e: Throwable) {
                lastError = e
            }
        }
        throw ConnektException(
            ErrorCode.PEER_OFFLINE,
            lastError?.message ?: "Could not connect to Hub pairing endpoint",
            lastError,
        )
    }

    private fun randomBytes(size: Int): ByteArray = ByteArray(size).also { random.nextBytes(it) }

    private fun sha256Hex(bytes: ByteArray): String =
        CpaceX25519.encodeHex(MessageDigest.getInstance("SHA-256").digest(bytes))

    companion object {
        private const val MAX_AUTO_CODE_CANDIDATES = 5
        private val HEX_32 = Regex("[0-9a-f]{32}")
        private val HEX_64 = Regex("[0-9a-f]{64}")

        fun normalizeSixDigitCode(raw: String): String? {
            val stripped = raw.replace("-", "").replace(" ", "").trim()
            return stripped.takeIf { it.length == 6 && it.all(Char::isDigit) }
        }

        fun toPairUrl(wsUrl: String): String {
            val uri = URI(wsUrl)
            val port = if (uri.port > 0) ":${uri.port}" else ""
            return "wss://${uri.host}$port/pair"
        }

        fun parseQrPayload(raw: String): ParsedQrPairing? {
            val uri = runCatching { URI(raw.trim()) }.getOrNull() ?: return null
            if (!uri.scheme.equals("connekt", ignoreCase = true) || !uri.host.equals("pair", ignoreCase = true)) {
                return null
            }
            val query = uri.rawQuery ?: return null
            var version = ""
            var hubId = ""
            var secret = ""
            var appId = ""
            val urls = mutableListOf<String>()
            for (part in query.split('&')) {
                if (part.isEmpty()) continue
                val eq = part.indexOf('=')
                if (eq <= 0) continue
                val key = part.substring(0, eq)
                val value = runCatching { URLDecoder.decode(part.substring(eq + 1), "UTF-8") }.getOrNull() ?: continue
                when (key) {
                    "v" -> version = value
                    "h" -> hubId = value.lowercase()
                    "s" -> secret = value.lowercase()
                    "a" -> appId = value.trim()
                    "u" -> if (HubPairing.isPairedUrl(value) && urls.size < 8) urls.add(value)
                }
            }
            if (version != "1" || !HEX_64.matches(hubId) || !HEX_32.matches(secret)) return null
            return ParsedQrPairing(hubId = hubId, secret = secret, urls = urls.distinct(), appId = appId)
        }
    }
}
