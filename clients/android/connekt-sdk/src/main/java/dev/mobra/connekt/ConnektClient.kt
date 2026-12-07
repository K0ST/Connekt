package dev.mobra.connekt

import android.content.Context
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper
import dev.mobra.connekt.internal.IdentityStore
import dev.mobra.connekt.internal.LanEndpointStore
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.AdbTransportClient
import dev.mobra.connekt.transport.LanWsTransportClient
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.StateFlow

internal val ConnektConfig.shouldStartLanImmediately: Boolean
    get() = lanServerUrl != null || (enableLan && lanAutoSwitch != LanAutoSwitch.OFF)

/**
 * Use [ConnektClient.channel] for the default connection.
 * Use [ConnektClient.create] for an independent connection.
 */
class ConnektClient private constructor(
    private val session: SessionManager,
    private val config: ConnektConfig,
) {
    /** Unique stable routing ID of this app instance across all transports. */
    val peerId: String
        get() = session.identity.peerId

    /** Returns `true` if at least one transport link is currently connected to PC Hub. */
    val isConnected: Boolean
        get() = session.isConnected

    /** Real-time connection state across configured transports. */
    val state: StateFlow<ConnectionState>
        get() = session.connectionState

    /** Live snapshot of all online peers connected to PC Hub. */
    val peers: StateFlow<List<PeerInfo>>
        get() = session.peers

    /** Isolated runtime controller for managing transport links (`connectLan`, `disconnectLan`, etc.). */
    val transports: TransportController = TransportController(
        readTimeoutMsProvider = { config.readTimeoutMs },
        replaceFn = { session.replaceTransport(it) },
        removeFn = { session.removeTransport(it) },
        cachedLanUrlsFn = { session.cachedLanUrls() },
        clearLanCacheFn = { session.clearLanCache() },
    )

    internal val defaultRequestTimeoutMs: Long
        get() = config.defaultRequestTimeoutMs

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
        val state: StateFlow<ConnectionState> get() = Connekt.state
        val peers: StateFlow<List<PeerInfo>> get() = Connekt.peers
        val transports: TransportController get() = Connekt.transports
        fun channel(name: String): ConnektChannel = Connekt.channel(name)
        fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Connekt.onAnyMessage(listener)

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
            config: ConnektConfig = ConnektConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient {
            return synchronized(this) {
                val existing = defaultInstance
                if (existing != null && !autoInitialized) {
                    check(existing.config.appId.orEmpty().trim() == config.appId.orEmpty().trim()) {
                        "Connekt is already initialized with a different appId. Use ConnektClient.create for another appId."
                    }
                    existing.start()
                    return existing
                }
                val next = create(context, config, extraTransports)
                existing?.stop()
                autoInitialized = false
                next.also {
                    defaultInstance = it
                    it.start()
                }
            }
        }

        /** Creates an independent [ConnektClient] instance without starting it automatically. */
        @JvmStatic
        @JvmOverloads
        fun create(
            context: Context,
            config: ConnektConfig = ConnektConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient {
            val appCtx = context.applicationContext
            val identity = IdentityStore.load(appCtx, config.appName)
            val lanStore = LanEndpointStore(appCtx, persist = config.rememberLastLanUrl, appId = config.appId)
            val multicastLockProvider: () -> WifiManager.MulticastLock? = {
                runCatching {
                    val wifi = appCtx.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                    wifi?.createMulticastLock("connekt-lan-discovery")
                }.getOrNull()
            }
            val autoLanFactory: () -> TransportClient = {
                LanWsTransportClient(
                    serverUrl = config.lanServerUrl,
                    enableUdpDiscovery = config.enableLanDiscovery,
                    discoveryPort = config.lanDiscoveryPort,
                    readTimeoutMs = config.readTimeoutMs,
                    candidateUrlsProvider = { lanStore.load() },
                    appId = config.appId.orEmpty().trim(),
                    multicastLockProvider = multicastLockProvider,
                )
            }

            val transports = buildList {
                if (config.enableAdb) {
                    add(
                        AdbTransportClient(
                            port = config.adbReversePort,
                            readTimeoutMs = config.readTimeoutMs,
                        ),
                    )
                }
                if (config.shouldStartLanImmediately) {
                    add(autoLanFactory())
                }
                addAll(extraTransports)
            }
            return ConnektClient(
                SessionManager(
                    identity = identity,
                    config = config,
                    initialTransports = transports,
                    lanEndpointStore = lanStore,
                    autoLanTransportFactory = if (config.enableLan) autoLanFactory else null,
                ),
                config,
            )
        }

        @JvmStatic
        fun getInstance(): ConnektClient? = defaultInstance
    }
}
