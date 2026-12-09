package dev.mobra.connekt

import android.content.Context
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper
import dev.mobra.connekt.internal.HubPairings
import dev.mobra.connekt.internal.IdentityStore
import dev.mobra.connekt.internal.LanEndpointStore
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.internal.WirelessPairingClient
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.AoaTransportClient
import dev.mobra.connekt.transport.AdbTransportClient
import dev.mobra.connekt.transport.LanWsTransportClient
import dev.mobra.connekt.transport.TransportClient
import dev.mobra.connekt.transport.asFrameTransport
import kotlinx.coroutines.flow.StateFlow

internal val ConnektConfig.shouldStartLanImmediately: Boolean
    get() = allowLan

/**
 * Use [ConnektClient.channel] for the default connection.
 * Use [ConnektClient.create] for an independent connection.
 */
class ConnektClient private constructor(
    private val session: SessionManager,
    private val config: ConnektConfig,
    private val aoa: AoaTransportClient?,
    private val extraTransports: List<TransportClient>,
    private val wirelessPairing: WirelessPairingClient?,
) {
    private fun requireWirelessPairing(): WirelessPairingClient =
        wirelessPairing ?: throw ConnektException(
            ErrorCode.INVALID_REQUEST,
            "Wireless pairing requires a ConnektClient created with an Android Context",
        )
    internal val files by lazy { dev.mobra.connekt.internal.FileTransfers(session) }

    /** Unique stable routing ID of this app instance across all transports. */
    val peerId: String
        get() = session.identity.peerId

    /** Returns `true` if at least one transport link is currently connected to PC Hub. */
    val isConnected: Boolean
        get() = session.isConnected

    val connection: ConnectionInfo get() = session.connection

    /** Real-time connection state across configured transports. */
    val state: StateFlow<ConnectionState>
        get() = session.connectionState

    /** Live snapshot of all online peers connected to PC Hub. */
    val peers: StateFlow<List<PeerInfo>>
        get() = session.peers

    /** Isolated runtime controller for managing transport links (`connectLan`, `disconnectLan`, etc.). */
    val transports: TransportController = TransportController(
        pairedHubIdsFn = { session.pairings?.all()?.map { it.id }.orEmpty() },
        forgetHubFn = { id -> session.pairings?.forget(id) == true },
        requestUsbPermissionFn = { result -> aoa?.requestPermission(result) ?: false },
        readTimeoutMsProvider = { config.advanced.readTimeoutMs },
        replaceFn = { session.replaceTransport(it) },
        removeFn = { session.removeTransport(it) },
        cachedLanUrlsFn = { session.cachedLanUrls() },
        clearLanCacheFn = { session.clearLanCache() },
    )

    internal val defaultRequestTimeoutMs: Long
        get() = config.requestTimeoutMs

    // Providers run before Application.onCreate. Make the client available for early listener
    // registration, but let an explicit init or stop cancel the first network connection.
    private var autoStartPending = false

    private fun scheduleAutoStart() {
        autoStartPending = true
        Handler(Looper.getMainLooper()).post {
            synchronized(this) {
                if (autoStartPending) {
                    autoStartPending = false
                    start()
                }
            }
        }
    }

    /** Starts background transport loops. Safe to call multiple times. */
    fun start() = session.start()

    /** Stops all active connections and background reconnect loops. */
    fun stop() {
        synchronized(this) { autoStartPending = false }
        session.stop()
    }

    /** Returns a [ConnektChannel] for messaging, requests, and streams. */
    fun channel(name: String): ConnektChannel = ConnektChannel(name) { this }

    /** Subscribes to all incoming `DATA` messages across every channel (useful for global logging). */
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription =
        session.onAnyMessage(listener)

    /** Subscribes to live connection and active path changes (invoked immediately with current state). */
    fun onConnectionChanged(listener: (ConnectionInfo) -> Unit): Subscription =
        session.onConnectionChanged(listener)

    /** Discovers LAN Hubs matching this client's `appId` for wireless pairing. */
    suspend fun discoverHubs(timeoutMs: Long = 2_500L): List<DiscoveredHubInfo> =
        requireWirelessPairing().discoverHubs(timeoutMs)

    /** Pairs wirelessly using either a `connekt://pair?...` QR payload or a 6-digit pairing code. */
    suspend fun pairWithCode(
        codeOrQr: String,
        target: DiscoveredHubInfo? = null,
        timeoutMs: Long = 15_000L,
    ): PairedHub = requireWirelessPairing().pairWithCode(codeOrQr, target, timeoutMs)

    /** Requests approval-based wireless pairing with a discovered Hub and displays the 6-digit SAS code. */
    suspend fun requestPairing(
        hub: DiscoveredHubInfo,
        onVerificationCode: ((String) -> Unit)? = null,
        timeoutMs: Long = 65_000L,
    ): PairedHub = requireWirelessPairing().requestPairing(hub, onVerificationCode, timeoutMs)

    internal fun postInternal(dst: String, channel: String, data: ByteArray): Boolean =
        session.post(dst, channel, data)

    internal fun postManyInternal(dsts: Collection<String>, channel: String, data: ByteArray): Boolean =
        session.post(dsts, channel, data)

    internal suspend fun sendInternal(dst: String, channel: String, data: ByteArray) =
        session.send(dst, channel, data)

    internal suspend fun sendManyInternal(dsts: Collection<String>, channel: String, data: ByteArray) =
        session.send(dsts, channel, data)

    internal suspend fun requestInternal(
        dst: String,
        channel: String,
        data: ByteArray,
        timeoutMs: Long,
    ): Payload = session.request(dst, channel, data, timeoutMs)

    internal fun requestAsyncInternal(
        dst: String,
        channel: String,
        data: ByteArray,
        timeoutMs: Long,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) = session.requestAsync(dst, channel, data, timeoutMs, onSuccess, onError)

    internal fun onMessageInternal(
        channel: String,
        listener: (IncomingMessage) -> Unit,
    ): Subscription = session.onMessage(channel, listener)

    internal fun onRequestInternal(
        channel: String,
        handler: suspend (IncomingRequest) -> Payload,
    ): Subscription = session.onRequest(channel, handler)

    internal suspend fun openStreamInternal(
        dst: String,
        channel: String,
        meta: Map<String, String>,
    ): OutboundStream = session.openStream(dst, channel, meta)

    internal suspend fun openStreamManyInternal(
        dsts: Collection<String>,
        channel: String,
        meta: Map<String, String>,
    ): OutboundStream = session.openStream(dsts, channel, meta)

    internal fun onStreamInternal(
        channel: String,
        handler: suspend (InboundStream) -> Unit,
    ): Subscription = session.onStream(channel, handler)

    companion object {
        // Kotlin and the Java-friendly Connekt shortcut share one default connection.
        fun init(
            context: Context,
            extraTransports: List<TransportClient> = emptyList(),
            configure: Connekt.ConfigBuilder.() -> Unit,
        ): ConnektClient = Connekt.init(context, extraTransports, configure)

        fun stop() = Connekt.stop()
        val peerId: String get() = Connekt.peerId
        val isConnected: Boolean get() = Connekt.isConnected
        val connection: ConnectionInfo get() = Connekt.connection
        val state: StateFlow<ConnectionState> get() = Connekt.state
        val peers: StateFlow<List<PeerInfo>> get() = Connekt.peers
        val transports: TransportController get() = Connekt.transports
        fun channel(name: String): ConnektChannel = Connekt.channel(name)
        fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Connekt.onAnyMessage(listener)
        fun onConnectionChanged(listener: (ConnectionInfo) -> Unit): Subscription = Connekt.onConnectionChanged(listener)
        suspend fun discoverHubs(timeoutMs: Long = 2_500L): List<DiscoveredHubInfo> = Connekt.discoverHubs(timeoutMs)
        suspend fun pairWithCode(
            codeOrQr: String,
            target: DiscoveredHubInfo? = null,
            timeoutMs: Long = 15_000L,
        ): PairedHub = Connekt.pairWithCode(codeOrQr, target, timeoutMs)
        suspend fun requestPairing(
            hub: DiscoveredHubInfo,
            onVerificationCode: ((String) -> Unit)? = null,
            timeoutMs: Long = 65_000L,
        ): PairedHub = Connekt.requestPairing(hub, onVerificationCode, timeoutMs)

        @Volatile
        private var defaultInstance: ConnektClient? = null

        @Volatile
        private var autoInitialized: Boolean = false

        internal fun initAuto(context: Context, config: ConnektConfig) {
            synchronized(this) {
                if (defaultInstance != null) return
                defaultInstance = create(context, config).also { it.scheduleAutoStart() }
                autoInitialized = true
            }
        }

        /**
         * Initializes and starts the default singleton [ConnektClient] instance.
         *
         * If auto-initialization ran earlier during process startup, calling [init] explicitly
         * cleanly replaces the auto-initialized instance with the caller's custom [config].
         */
        @JvmStatic
        @JvmOverloads
        fun init(
            context: Context,
            config: ConnektConfig? = null,
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient {
            return synchronized(this) {
                val existing = defaultInstance
                if (existing != null && config == null && extraTransports.isEmpty()) {
                    existing.start()
                    return existing
                }
                val requested = config ?: ConnektConfig()
                if (existing != null) {
                    val sameApp = existing.config.appId.orEmpty().trim() == requested.appId.orEmpty().trim()
                    val sameSettings = sameApp && existing.config.copy(appId = requested.appId) == requested
                    if (sameSettings && (extraTransports.isEmpty() || existing.extraTransports == extraTransports)) {
                        autoInitialized = false
                        existing.start()
                        return existing
                    }
                    if (!autoInitialized) {
                        check(sameApp) { "Connekt is already initialized with a different appId. Use ConnektClient.create for another appId." }
                        error("Connekt is already initialized with different settings. Use ConnektClient.create for a different configuration.")
                    }
                }
                val next = create(context, requested, extraTransports)
                if (existing != null) {
                    warnIfReplacingAutoInitialized(existing, requested.advanced.logger)
                    existing.stop()
                }
                autoInitialized = false
                next.also {
                    defaultInstance = it
                    it.start()
                }
            }
        }

        internal fun warnIfReplacingAutoInitialized(
            existing: ConnektClient,
            targetLogger: ConnektLogger,
        ) {
            val hadListeners = existing.session.hasActiveListenersOrHandlers()
            val wasRunning = existing.session.isRunning
            if (!hadListeners && !wasRunning) return
            val details = buildList {
                if (hadListeners) add("active listeners/handlers will not be migrated")
                if (wasRunning) add("running session will be stopped")
            }.joinToString("; ")
            val message = "ConnektClient.init() is replacing an auto-initialized default instance ($details). " +
                "Call ConnektClient.init() in Application.onCreate() before registering handlers, " +
                "or disable auto-init via manifest metadata dev.mobra.connekt.auto_init=false."
            targetLogger.warn("ConnektSDK", message)
            if (existing.config.advanced.logger !== targetLogger) {
                existing.config.advanced.logger.warn("ConnektSDK", message)
            }
        }

        /** Creates a stopped client using the stable address of this app process. Use [createNamed] for simultaneous clients. */
        @JvmStatic
        @JvmOverloads
        fun create(
            context: Context,
            config: ConnektConfig = ConnektConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient {
            return createInstance(context, config, extraTransports, null)
        }

        /** Creates a separately addressable client. Reuse the same name after restart. */
        @JvmStatic
        @JvmOverloads
        fun createNamed(
            context: Context,
            instanceName: String,
            config: ConnektConfig = ConnektConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient = createInstance(context, config, extraTransports, instanceName)

        private fun createInstance(
            context: Context, config: ConnektConfig, extraTransports: List<TransportClient>, instanceName: String?,
        ): ConnektClient {
            val validatedExtras = extraTransports.map { client ->
                val frameTransport = client.asFrameTransport()
                if ((frameTransport.isCustom || frameTransport.kind.policyFamily == null) &&
                    !config.allowsTransportKind(frameTransport.kind)
                ) {
                    throw IllegalArgumentException(
                        "Custom transport '${frameTransport.kind.wireName}' conflicts with config.transports=${config.transports}; " +
                            "leave config.transports null to allow custom transports",
                    )
                }
                frameTransport
            }
            val appCtx = context.applicationContext
            val baseIdentity = IdentityStore.load(appCtx, config.appName)
            val identity = if (instanceName == null) baseIdentity else IdentityStore.forInstance(baseIdentity, instanceName)
            val pairings = HubPairings.open(appCtx.noBackupFilesDir, config.appId.orEmpty().trim(), identity.peerId)
            val lanStore = LanEndpointStore(appCtx, persist = config.advanced.rememberLastLanUrl, appId = config.appId)
            val multicastLockProvider: () -> WifiManager.MulticastLock? = {
                runCatching {
                    val wifi = appCtx.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                    wifi?.createMulticastLock("connekt-lan-discovery")
                }.getOrNull()
            }
            val autoLanFactory: () -> TransportClient = {
                LanWsTransportClient(
                    serverUrl = config.lan?.url?.trim()?.takeIf { it.isNotEmpty() },
                    enableUdpDiscovery = config.advanced.enableLanDiscovery,
                    discoveryPort = config.advanced.lanDiscoveryPort,
                    readTimeoutMs = config.advanced.readTimeoutMs,
                    candidateUrlsProvider = { lanStore.load() },
                    pairings = pairings,
                    pairingRequired = config.pairingRequired,
                    appId = config.appId.orEmpty().trim(),
                    multicastLockProvider = multicastLockProvider,
                )
            }

            val aoa = if (config.enableAoa) AoaTransportClient(appCtx, config.effectiveUsb) else null
            val transports = buildList {
                aoa?.let { add(it) }
                if (config.enableAdb) {
                    add(
                        AdbTransportClient(
                            port = config.effectiveAdbPort,
                            tryPairingSocket = true,
                            readTimeoutMs = config.advanced.readTimeoutMs,
                        ),
                    )
                }
                if (config.shouldStartLanImmediately) {
                    add(autoLanFactory())
                }
                addAll(validatedExtras)
            }
            val session = SessionManager(
                identity = identity,
                fileResolver = appCtx.contentResolver,
                fileRoot = appCtx.filesDir,
                pairings = pairings,
                localNetworkAllowed = {
                    android.os.Build.VERSION.SDK_INT < 37 || appCtx.applicationInfo.targetSdkVersion < 37 ||
                        appCtx.checkSelfPermission("android.permission.ACCESS_LOCAL_NETWORK") == android.content.pm.PackageManager.PERMISSION_GRANTED
                },
                config = config,
                initialTransports = transports,
                lanEndpointStore = lanStore,
                autoLanTransportFactory = if (config.allowLan) autoLanFactory else null,
            )
            val wirelessPairing = WirelessPairingClient(
                config = config,
                identity = identity,
                pairings = pairings,
                multicastLockProvider = multicastLockProvider,
                onPaired = { urls -> session.notifyWirelessPaired(urls) },
            )
            return ConnektClient(
                session,
                config,
                aoa,
                extraTransports.toList(),
                wirelessPairing,
            )
        }

        @JvmStatic
        fun getInstance(): ConnektClient? = defaultInstance
    }
}
