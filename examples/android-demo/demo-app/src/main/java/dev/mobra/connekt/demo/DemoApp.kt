package dev.mobra.connekt.demo

import android.app.Application
import android.content.ContentValues
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import androidx.core.content.FileProvider
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.FileProgress
import dev.mobra.connekt.FileSegment
import dev.mobra.connekt.FileSegmentState
import dev.mobra.connekt.PairingMode
import dev.mobra.connekt.PathTransferStats
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Subscription
import dev.mobra.connekt.Target
import dev.mobra.connekt.Transport
import dev.mobra.connekt.protocol.ConnectionState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.io.OutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.atomic.AtomicLong
import java.util.zip.CRC32

enum class LogDirection {
    IN_DATA,
    OUT_DATA,
    IN_REQ,
    OUT_REQ,
    ERROR,
    SYSTEM,
}

data class InspectorEntry(
    val id: Long,
    val timestamp: String,
    val direction: LogDirection,
    val channel: String,
    val peer: String,
    val summary: String,
    val sizeBytes: Long = 0L,
)

data class TrafficPulse(
    val id: Long,
    val direction: LogDirection,
    val peer: String,
    val channel: String,
    val sizeBytes: Long,
    val createdAtMs: Long,
    val peers: List<String> = emptyList(),
)

enum class StreamPolicy(val label: String) {
    ACCEPT_ALL("Accept all"),
    REJECT_VIDEO("Reject video/mp4"),
    PNG_ONLY("PNG only"),
}

data class StreamRecord(
    val id: Long,
    val timestamp: String,
    val streamId: Int,
    val src: String,
    val channel: String,
    val mime: String,
    val filename: String = "",
    val bytes: Long,
    val chunks: Long,
    val elapsedMs: Double,
    val crc32: String = "",
    val savedPath: String = "",
    val status: String,
    val ok: Boolean,
)

enum class BenchmarkMode(val label: String, val channel: String) {
    UPLOAD("Upload (bench_sink)", "bench_sink"),
    ROUND_TRIP("Round-Trip (bench_echo)", "bench_echo"),
}

enum class MiniAppScene(val wireId: String, val label: String) {
    HOME("home", "Apps"),
    FILE_DROP("file_drop", "File Drop"),
    VIDEO_STREAM("video_stream", "Video Stream"),
    EMBER_ARENA("ember_arena", "Ember Arena"),
    NEON_PONG("neon_pong", "Neon Pong"),
}

enum class VideoStreamRole {
    IDLE,
    RECEIVING,
    BROADCASTING,
}

data class VideoStreamState(
    val sessionId: Long = 0L,
    val role: VideoStreamRole = VideoStreamRole.IDLE,
    val filename: String = "",
    val peerLabel: String = "",
    val localUri: Uri? = null,
    val broadcastTargets: List<String> = emptyList(),
    val frame: Bitmap? = null,
    val frameSeq: Long = 0L,
    val fps: Double = 0.0,
    val mbps: Double = 0.0,
    val videoWidth: Int = 0,
    val videoHeight: Int = 0,
    val positionMs: Int = 0,
    val durationMs: Int = 0,
)

data class SceneSyncEvent(
    val scene: MiniAppScene,
    val from: String,
    val nonce: Long,
)

data class ThemeSyncEvent(
    val dark: Boolean,
    val from: String,
    val nonce: Long,
)

data class HubFeedItem(
    val id: Long,
    val timestamp: String,
    val kind: String,
    val channel: String,
    val peer: String,
    val text: String,
    val elapsedMs: Double? = null,
    val isError: Boolean = false,
)

data class ContinuousBenchStats(
    val running: Boolean = false,
    val target: String = Target.PC,
    val sizeKb: Int = 1024,
    val mode: BenchmarkMode = BenchmarkMode.UPLOAD,
    val currentMbps: Double = 0.0,
    val avgMbps: Double = 0.0,
    val totalBytes: Long = 0L,
    val lastRttMs: Double = 0.0,
    val iterations: Int = 0,
    val verified: Boolean = true,
    val transport: String = "",
    val samples: List<Double> = emptyList(),
    val error: String? = null,
)

data class LiveEventItem(
    val id: Long,
    val direction: String,
    val seq: Long,
    val peerLabel: String,
    val channel: String,
    val summary: String,
    val timestamp: String,
)

data class NavSyncEvent(
    val tab: String? = null,
    val scene: MiniAppScene? = null,
    val benchMode: String? = null,
    val apiLang: String? = null,
    val from: String = "",
    val nonce: Long = 0L,
)

data class InboundBenchState(
    val active: Boolean = false,
    val fromLabel: String = "",
    val mode: String = "upload",
    val currentMbps: Double = 0.0,
    val avgMbps: Double = 0.0,
    val totalBytes: Long = 0L,
    val packets: Int = 0,
    val crcOk: Boolean = true,
    val samples: List<Double> = emptyList(),
)

data class LiveEventRxState(
    val active: Boolean = false,
    val total: Long = 0L,
    val rateHz: Double = 0.0,
    val lastFrom: String = "",
    val recent: List<LiveEventItem> = emptyList(),
)

data class FileDropItem(
    val id: Long,
    val direction: String,
    val filename: String,
    val mime: String,
    val bytes: Long,
    val mbps: Double,
    val peerLabel: String,
    val contentUri: String = "",
    val pathSummary: String = "",
)

data class FileDropProgress(
    val title: String,
    val fraction: Float,
    val rateLabel: String,
    val stage: String = "sending",
    val bytes: Long = 0L,
    val totalBytes: Long = 0L,
    val resumedBytes: Long = 0L,
    val byPath: Map<String, PathTransferStats> = emptyMap(),
    val segments: List<FileSegment> = emptyList(),
    val onCancel: (() -> Unit)? = null,
)

data class BenchResult(
    val id: Long,
    val timestamp: String,
    val target: String,
    val transport: String,
    val mode: BenchmarkMode,
    val sizeKb: Int,
    val elapsedMs: Double,
    val mbPerSec: Double,
    val crc32: String,
    val verified: Boolean,
    val error: String? = null,
)

class DemoApp : Application() {
    private val appScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val entryIdSeq = AtomicLong(1L)
    private val benchIdSeq = AtomicLong(1L)

    private val _logs = MutableStateFlow<List<InspectorEntry>>(emptyList())
    val logs: StateFlow<List<InspectorEntry>> = _logs.asStateFlow()

    private val _trafficPulses = MutableStateFlow<List<TrafficPulse>>(emptyList())
    val trafficPulses: StateFlow<List<TrafficPulse>> = _trafficPulses.asStateFlow()

    private val _toggleHandlerEnabled = MutableStateFlow(false)
    val toggleHandlerEnabled: StateFlow<Boolean> = _toggleHandlerEnabled.asStateFlow()

    private val _streamRunning = MutableStateFlow(false)
    val streamRunning: StateFlow<Boolean> = _streamRunning.asStateFlow()

    private val _streamRateHz = MutableStateFlow(20)
    val streamRateHz: StateFlow<Int> = _streamRateHz.asStateFlow()

    private val _streamSentCount = MutableStateFlow(0L)
    val streamSentCount: StateFlow<Long> = _streamSentCount.asStateFlow()

    private val _streamDroppedCount = MutableStateFlow(0L)
    val streamDroppedCount: StateFlow<Long> = _streamDroppedCount.asStateFlow()

    private val _benchRunning = MutableStateFlow(false)
    val benchRunning: StateFlow<Boolean> = _benchRunning.asStateFlow()

    private val _benchHistory = MutableStateFlow<List<BenchResult>>(emptyList())
    val benchHistory: StateFlow<List<BenchResult>> = _benchHistory.asStateFlow()

    private val _streamPolicy = MutableStateFlow(StreamPolicy.REJECT_VIDEO)
    val streamPolicy: StateFlow<StreamPolicy> = _streamPolicy.asStateFlow()

    private val _recentStreams = MutableStateFlow<List<StreamRecord>>(emptyList())
    val recentStreams: StateFlow<List<StreamRecord>> = _recentStreams.asStateFlow()

    private val _myName = MutableStateFlow(PeerNames.pickRandom())
    val myName: StateFlow<String> = _myName.asStateFlow()

    private val _peerAliases = MutableStateFlow<Map<String, String>>(emptyMap())
    val peerAliases: StateFlow<Map<String, String>> = _peerAliases.asStateFlow()

    private val _sceneSync = MutableStateFlow<SceneSyncEvent?>(null)
    val sceneSync: StateFlow<SceneSyncEvent?> = _sceneSync.asStateFlow()

    private val _navSync = MutableStateFlow<NavSyncEvent?>(null)
    val navSync: StateFlow<NavSyncEvent?> = _navSync.asStateFlow()

    @Volatile
    private var curTabWire: String = "hub"

    @Volatile
    private var curSceneWire: String = "home"

    @Volatile
    private var curBenchModeWire: String = "throughput"

    @Volatile
    private var curApiLangWire: String = "kotlin"

    private val _inboundBench = MutableStateFlow(InboundBenchState())
    val inboundBench: StateFlow<InboundBenchState> = _inboundBench.asStateFlow()

    @Volatile
    private var inboundBenchStartNs: Long = 0L

    @Volatile
    private var inboundBenchLastNs: Long = 0L

    @Volatile
    private var inboundBenchWatchdog: Job? = null

    @Volatile
    private var liveEventsRxWatchdog: Job? = null

    private val _themeSync = MutableStateFlow<ThemeSyncEvent?>(null)
    val themeSync: StateFlow<ThemeSyncEvent?> = _themeSync.asStateFlow()

    @Volatile
    private var currentDarkTheme: Boolean = true

    private val _hubFeed = MutableStateFlow<List<HubFeedItem>>(emptyList())
    val hubFeed: StateFlow<List<HubFeedItem>> = _hubFeed.asStateFlow()

    private val _hubSubChannel = MutableStateFlow<String?>(null)
    val hubSubChannel: StateFlow<String?> = _hubSubChannel.asStateFlow()

    @Volatile
    private var hubSubscription: Subscription? = null

    private val _continuousBench = MutableStateFlow(ContinuousBenchStats())
    val continuousBench: StateFlow<ContinuousBenchStats> = _continuousBench.asStateFlow()

    @Volatile
    private var continuousBenchJob: Job? = null

    private val _streamTarget = MutableStateFlow(Target.PC)
    val streamTarget: StateFlow<String> = _streamTarget.asStateFlow()

    private val _liveEventsOut = MutableStateFlow<List<LiveEventItem>>(emptyList())
    val liveEventsOut: StateFlow<List<LiveEventItem>> = _liveEventsOut.asStateFlow()

    private val _liveEventsRx = MutableStateFlow(LiveEventRxState())
    val liveEventsRx: StateFlow<LiveEventRxState> = _liveEventsRx.asStateFlow()

    private val _arenaState = MutableStateFlow(ArenaSnapshot())
    val arenaState: StateFlow<ArenaSnapshot> = _arenaState.asStateFlow()

    private val arenaSeq = AtomicLong(1L)

    fun sendArenaVel(vx: Float, vy: Float) {
        val ts = android.os.SystemClock.elapsedRealtime() % 1_000_000L
        val body = JSONObject()
            .put("k", "vel")
            .put("vx", String.format(Locale.US, "%.4f", vx).toDouble())
            .put("vy", String.format(Locale.US, "%.4f", vy).toDouble())
            .put("ts", ts)
            .toString()
        ConnektClient.channel("game_in").post(body)
    }

    fun sendArenaCharge(value: Float) {
        val ts = android.os.SystemClock.elapsedRealtime() % 1_000_000L
        val body = JSONObject()
            .put("k", "chg")
            .put("v", String.format(Locale.US, "%.2f", value.coerceIn(0f, 1f)).toDouble())
            .put("ts", ts)
            .toString()
        ConnektClient.channel("game_in").post(body)
    }

    fun sendArenaFire(power: Float) {
        val ts = android.os.SystemClock.elapsedRealtime() % 1_000_000L
        val body = JSONObject()
            .put("k", "fire")
            .put("p", String.format(Locale.US, "%.2f", power.coerceIn(0f, 1f)).toDouble())
            .put("ts", ts)
            .toString()
        ConnektClient.channel("game_in").post(body)
    }

    fun sendArenaCtl(action: String) {
        val body = JSONObject().put("k", "ctl").put("a", action).toString()
        ConnektClient.channel("game_in").post(body)
    }

    private val _pongState = MutableStateFlow(PongSnapshot())
    val pongState: StateFlow<PongSnapshot> = _pongState.asStateFlow()

    private val pongSeq = AtomicLong(1L)

    fun sendPongPad(pos: Float) {
        val ts = android.os.SystemClock.elapsedRealtime() % 1_000_000L
        val body = JSONObject()
            .put("k", "pad")
            .put("p", String.format(Locale.US, "%.4f", pos.coerceIn(0.05f, 0.95f)).toDouble())
            .put("ts", ts)
            .toString()
        ConnektClient.channel("pong_in").post(body)
    }

    fun sendPongSmash() {
        val ts = android.os.SystemClock.elapsedRealtime() % 1_000_000L
        val body = JSONObject().put("k", "smash").put("ts", ts).toString()
        ConnektClient.channel("pong_in").post(body)
    }

    fun sendPongCtl(action: String) {
        val body = JSONObject().put("k", "ctl").put("a", action).toString()
        ConnektClient.channel("pong_in").post(body)
    }

    @Volatile
    private var rxWindowStartNs: Long = System.nanoTime()

    @Volatile
    private var rxWindowCount: Long = 0L

    fun reportCurrentTheme(dark: Boolean) {
        currentDarkTheme = dark
    }

    fun broadcastTheme(dark: Boolean) {
        currentDarkTheme = dark
        val body = JSONObject().put("theme", if (dark) "dark" else "light").toString()
        ConnektClient.channel("theme_sync").postTo(Target.ALL, body)
    }

    fun clearHubFeed() {
        _hubFeed.value = emptyList()
    }

    private fun recordHubSubMessage(src: String, channel: String, text: String) {
        if (channel == "theme_sync" || channel == "scene_sync" || channel == "live_events" || channel == "game_state" || channel == "game_in") return
        val from = resolvePeerLabel(src)
        val item = HubFeedItem(
            id = entryIdSeq.getAndIncrement(),
            timestamp = nowTimestamp(),
            kind = "SUB",
            channel = channel,
            peer = from,
            text = text.take(200),
        )
        _hubFeed.update { (listOf(item) + it).take(30) }
    }

    @Synchronized
    fun toggleHubSubscribe(channel: String?) {
        hubSubscription?.cancel()
        hubSubscription = null
        val cleaned = channel?.trim()?.ifBlank { null }
        if (cleaned == null) {
            _hubSubChannel.value = null
            return
        }
        _hubSubChannel.value = cleaned
        hubSubscription = if (cleaned == "*") {
            ConnektClient.onAnyMessage { msg -> recordHubSubMessage(msg.src, msg.channel, msg.text) }
        } else {
            ConnektClient.channel(cleaned).onMessage { msg -> recordHubSubMessage(msg.src, msg.channel, msg.text) }
        }
    }

    suspend fun hubSend(target: String, channel: String, text: String): Boolean {
        val ch = channel.trim().ifBlank { "chat" }
        return try {
            ConnektClient.channel(ch).sendTo(target, text)
            val label = resolvePeerLabel(target)
            recordLog(LogDirection.OUT_DATA, ch, target, text.take(160), text.toByteArray().size.toLong())
            val item = HubFeedItem(
                id = entryIdSeq.getAndIncrement(),
                timestamp = nowTimestamp(),
                kind = "SEND",
                channel = ch,
                peer = label,
                text = text.take(200),
            )
            _hubFeed.update { (listOf(item) + it).take(30) }
            true
        } catch (t: Throwable) {
            val item = HubFeedItem(
                id = entryIdSeq.getAndIncrement(),
                timestamp = nowTimestamp(),
                kind = "ERR",
                channel = ch,
                peer = resolvePeerLabel(target),
                text = t.message ?: "Send failed",
                isError = true,
            )
            _hubFeed.update { (listOf(item) + it).take(30) }
            false
        }
    }

    suspend fun hubRequest(target: String, channel: String, text: String): HubFeedItem {
        val ch = channel.trim().ifBlank { "echo" }
        val label = resolvePeerLabel(target)
        val startNs = System.nanoTime()
        return try {
            val resp = ConnektClient.channel(ch).requestTo(target, text, timeoutMs = 6_000L)
            val ms = (System.nanoTime() - startNs) / 1_000_000.0
            recordLog(LogDirection.OUT_REQ, ch, target, "Reply (${String.format(Locale.US, "%.1f", ms)}ms): ${resp.text.take(140)}", resp.size.toLong())
            val item = HubFeedItem(
                id = entryIdSeq.getAndIncrement(),
                timestamp = nowTimestamp(),
                kind = "REQ",
                channel = ch,
                peer = label,
                text = resp.text.take(240),
                elapsedMs = ms,
            )
            _hubFeed.update { (listOf(item) + it).take(30) }
            item
        } catch (t: Throwable) {
            val ms = (System.nanoTime() - startNs) / 1_000_000.0
            val item = HubFeedItem(
                id = entryIdSeq.getAndIncrement(),
                timestamp = nowTimestamp(),
                kind = "ERR",
                channel = ch,
                peer = label,
                text = if (target == Target.PC && (t as? ConnektException)?.code == ErrorCode.NO_HANDLER) {
                    "PC connected. Open the PC debugger or register a reply for '$ch'."
                } else {
                    t.message ?: "Request failed"
                },
                elapsedMs = ms,
                isError = true,
            )
            _hubFeed.update { (listOf(item) + it).take(30) }
            item
        }
    }

    private val _fileDropItems = MutableStateFlow<List<FileDropItem>>(emptyList())
    val fileDropItems: StateFlow<List<FileDropItem>> = _fileDropItems.asStateFlow()

    private val _fileDropProgress = MutableStateFlow<FileDropProgress?>(null)
    val fileDropProgress: StateFlow<FileDropProgress?> = _fileDropProgress.asStateFlow()

    private val _videoStreamState = MutableStateFlow(VideoStreamState())
    val videoStreamState: StateFlow<VideoStreamState> = _videoStreamState.asStateFlow()

    @Volatile
    private var videoBroadcastJob: Job? = null

    @Volatile
    private var videoBroadcastQueue: Channel<RawLiveFrame>? = null

    @Volatile
    private var videoReceiveDecodeJob: Job? = null

    fun clearVideoStream() {
        val oldQueue = videoBroadcastQueue
        videoBroadcastQueue = null
        oldQueue?.close()
        videoBroadcastJob?.cancel()
        videoBroadcastJob = null
        videoReceiveDecodeJob?.cancel()
        videoReceiveDecodeJob = null
        _videoStreamState.value = VideoStreamState()
    }

    fun startVideoBroadcast(
        uri: Uri,
        targets: List<String>,
        targetLabel: String,
        onError: (String) -> Unit,
    ) {
        clearVideoStream()
        var filename = "video.mp4"
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0 && !c.isNull(idx)) filename = c.getString(idx)
            }
        }
        val sid = entryIdSeq.getAndIncrement()
        val queue = Channel<RawLiveFrame>(Channel.CONFLATED)
        videoBroadcastQueue = queue
        _videoStreamState.value = VideoStreamState(
            sessionId = sid,
            role = VideoStreamRole.BROADCASTING,
            filename = filename,
            peerLabel = targetLabel,
            localUri = uri,
            broadcastTargets = targets,
        )
        videoBroadcastJob = appScope.launch(Dispatchers.IO) {
            val meta = mapOf(
                "mode" to "live_frames",
                "format" to "jpeg",
                "filename" to filename,
                "source" to BuildConfig.DEMO_LABEL,
            )
            var windowStartNs = System.nanoTime()
            var windowFrames = 0
            var windowBytes = 0L
            var seq = 0L
            try {
                ConnektClient.channel("video_stream").openStream(to = targets, meta = meta).writeToEnd { out ->
                    for (frame in queue) {
                        val packet = LiveFrameCodec.encode(frame.jpegBytes, frame.posMs, frame.durMs)
                        out.write(packet)
                        seq += 1
                        windowFrames += 1
                        windowBytes += packet.size
                        val nowNs = System.nanoTime()
                        val elapsedS = (nowNs - windowStartNs) / 1_000_000_000.0
                        if (elapsedS >= 0.5) {
                            val fps = windowFrames / elapsedS
                            val mbps = (windowBytes / (1024.0 * 1024.0)) / elapsedS
                            windowStartNs = nowNs
                            windowFrames = 0
                            windowBytes = 0L
                            _videoStreamState.update { cur ->
                                if (cur.sessionId != sid) cur else cur.copy(
                                    frameSeq = seq,
                                    fps = fps,
                                    mbps = mbps,
                                    positionMs = frame.posMs,
                                    durationMs = if (frame.durMs > 0) frame.durMs else cur.durationMs,
                                )
                            }
                        }
                    }
                }
            } catch (t: Throwable) {
                if (isActive && _videoStreamState.value.sessionId == sid) {
                    withContext(Dispatchers.Main) { onError("Stream stopped: ${t.message}") }
                    clearVideoStream()
                }
            }
        }
    }

    fun pushBroadcastFrame(
        sessionId: Long,
        jpegBytes: ByteArray,
        posMs: Int,
        durMs: Int,
        width: Int,
        height: Int,
    ) {
        if (_videoStreamState.value.sessionId != sessionId) return
        videoBroadcastQueue?.trySend(RawLiveFrame(jpegBytes, posMs, durMs))
        _videoStreamState.update { cur ->
            if (cur.sessionId != sessionId) cur else cur.copy(
                videoWidth = if (width > 0) width else cur.videoWidth,
                videoHeight = if (height > 0) height else cur.videoHeight,
                positionMs = posMs,
                durationMs = if (durMs > 0) durMs else cur.durationMs,
            )
        }
    }

    fun displayNameFor(peerId: String, fallback: String = ""): String {
        if (peerId == Target.PC) return "PC Hub"
        if (peerId == Target.ALL) return "All"
        if (peerId == ConnektClient.peerId) return _myName.value
        _peerAliases.value[peerId]?.takeIf { it.isNotBlank() }?.let { return it }
        ConnektClient.peers.value.firstOrNull { it.peerId == peerId }?.appName?.takeIf { it.isNotBlank() }?.let { return it }
        return fallback.ifBlank { peerId }
    }

    fun reportNavState(tab: String, scene: MiniAppScene, benchMode: String, apiLang: String) {
        curTabWire = tab
        curSceneWire = scene.wireId
        curBenchModeWire = benchMode
        curApiLangWire = apiLang
    }

    fun broadcastNavSync(
        tab: String,
        scene: MiniAppScene = MiniAppScene.HOME,
        benchMode: String? = null,
        apiLang: String? = null,
    ) {
        curTabWire = tab
        curSceneWire = scene.wireId
        if (benchMode != null) curBenchModeWire = benchMode
        if (apiLang != null) curApiLangWire = apiLang
        val obj = JSONObject().apply {
            put("tab", tab)
            put("scene", scene.wireId)
            if (benchMode != null) put("bench_mode", benchMode)
            if (apiLang != null) put("api_lang", apiLang)
        }
        ConnektClient.channel("scene_sync").postTo(Target.ALL, obj.toString())
    }

    fun broadcastScene(scene: MiniAppScene) {
        broadcastNavSync(tab = "apps", scene = scene)
    }

    private fun postBenchSync(kind: String, state: String, target: String) {
        val obj = JSONObject().apply {
            put("kind", kind)
            put("state", state)
            put("from", _myName.value)
        }
        ConnektClient.channel("bench_sync").postTo(target, obj.toString())
    }

    private fun recordInboundBenchPacket(srcPeerId: String, byteLen: Int, mode: String, crcOk: Boolean) {
        val nowNs = System.nanoTime()
        val from = resolvePeerLabel(srcPeerId)
        val cur = _inboundBench.value
        val freshSession = !cur.active || cur.fromLabel != from || inboundBenchStartNs == 0L
        if (freshSession) {
            inboundBenchStartNs = nowNs
            inboundBenchLastNs = nowNs
        }
        val dtSec = ((nowNs - inboundBenchLastNs) / 1_000_000_000.0).coerceAtLeast(0.005)
        inboundBenchLastNs = nowNs
        val roundBytes = if (mode == "roundtrip") byteLen.toLong() * 2L else byteLen.toLong()
        val newTotal = if (freshSession) roundBytes else cur.totalBytes + roundBytes
        val allSec = ((nowNs - inboundBenchStartNs) / 1_000_000_000.0).coerceAtLeast(0.01)
        val avgMbps = (newTotal.toDouble() / (1024.0 * 1024.0)) / allSec
        val instMbps = if (freshSession) avgMbps else ((roundBytes.toDouble() / (1024.0 * 1024.0)) / dtSec).coerceAtMost(500.0)
        val nextSamples = ((if (freshSession) emptyList() else cur.samples) + instMbps).takeLast(32)
        _inboundBench.value = InboundBenchState(
            active = true,
            fromLabel = from,
            mode = mode,
            currentMbps = instMbps,
            avgMbps = avgMbps,
            totalBytes = newTotal,
            packets = if (freshSession) 1 else cur.packets + 1,
            crcOk = crcOk,
            samples = nextSamples,
        )
        inboundBenchWatchdog?.cancel()
        inboundBenchWatchdog = appScope.launch {
            delay(1_800L)
            _inboundBench.value = InboundBenchState()
            inboundBenchStartNs = 0L
        }
    }

    fun setStreamPolicy(policy: StreamPolicy) {
        _streamPolicy.value = policy
        recordLog(
            direction = LogDirection.SYSTEM,
            channel = "stream_demo",
            peer = "local",
            summary = "Stream meta policy -> ${policy.label}",
        )
    }

    @Volatile
    private var toggleSubscription: Subscription? = null

    @Volatile
    private var streamJob: Job? = null

    override fun onCreate() {
        super.onCreate()
        ConnektClient.init(this) {
            appId = BuildConfig.HUB_APP_ID.ifEmpty { null }
            val configuredTransports = BuildConfig.HUB_TRANSPORTS
                .split(",")
                .map { it.trim().lowercase() }
                .filter { it.isNotEmpty() }
                .map {
                    when (it) {
                        "usb" -> Transport.USB
                        "lan" -> Transport.LAN
                        else -> error("Unknown transport: $it")
                    }
                }
            if (configuredTransports.isNotEmpty()) {
                transports = configuredTransports
            }
            val allowLan = configuredTransports.isEmpty() || Transport.LAN in configuredTransports
            val configuredUrl = BuildConfig.HUB_LAN_URL.takeIf { allowLan && it.isNotEmpty() }
            if (configuredUrl != null) {
                lan { url = configuredUrl }
            }
            val configuredPairingMode = BuildConfig.HUB_PAIRING_MODE.trim().lowercase()
            if (allowLan && (configuredPairingMode.isNotEmpty() || configuredUrl?.startsWith("ws://") == true)) {
                pairing {
                    mode = if (configuredPairingMode == "optional" || configuredUrl?.startsWith("ws://") == true) {
                        PairingMode.OPTIONAL
                    } else {
                        PairingMode.REQUIRED
                    }
                }
            }
            advanced {
                enableLanDiscovery = true
                rememberLastLanUrl = BuildConfig.HUB_REMEMBER_LAN
            }
            appName = _myName.value
        }

        // Auto-deduplicate random English names across all connected peers.
        ConnektClient.channel("peer_alias").onMessage { msg ->
            val obj = runCatching { JSONObject(msg.text) }.getOrNull() ?: return@onMessage
            val pid = obj.optString("peer_id", msg.src).ifBlank { msg.src }
            val name = obj.optString("name", "").trim()
            if (pid.isNotEmpty() && name.isNotEmpty()) {
                _peerAliases.update { it + (pid to name) }
            }
        }
        appScope.launch {
            ConnektClient.peers.collect { list ->
                val mine = _myName.value
                val others = list.filter { it.peerId != ConnektClient.peerId }
                val used = others.map { p ->
                    (_peerAliases.value[p.peerId] ?: p.appName).trim()
                }.filter { it.isNotEmpty() }.toSet()
                val conflict = others.any { p ->
                    val otherName = (_peerAliases.value[p.peerId] ?: p.appName).trim()
                    otherName.equals(mine, ignoreCase = true) && ConnektClient.peerId > p.peerId
                }
                if (conflict) {
                    val fresh = PeerNames.pickRandom(used + mine)
                    _myName.value = fresh
                    _peerAliases.update { it + (ConnektClient.peerId to fresh) }
                    val body = JSONObject().put("peer_id", ConnektClient.peerId).put("name", fresh).toString()
                    ConnektClient.channel("peer_alias").postTo(Target.ALL, body)
                } else if (_peerAliases.value[ConnektClient.peerId] == mine) {
                    // Re-broadcast renamed alias when peers join so newcomers stay in sync.
                    val body = JSONObject().put("peer_id", ConnektClient.peerId).put("name", mine).toString()
                    ConnektClient.channel("peer_alias").postTo(Target.ALL, body)
                }
            }
        }

        recordLog(
            direction = LogDirection.SYSTEM,
            channel = "init",
            peer = ConnektClient.peerId,
            summary = "SDK initialized as ${_myName.value} (${ConnektClient.peerId})",
        )

        // Ember Arena 30Hz state stream from PC authoritative physics engine.
        ConnektClient.channel("game_state").onMessage { msg ->
            val nowEl = android.os.SystemClock.elapsedRealtime()
            val snap = ArenaSnapshot.parse(
                json = msg.text,
                seq = arenaSeq.getAndIncrement(),
                myPeerId = ConnektClient.peerId,
                nowElapsedMs = nowEl,
                prevRtt = _arenaState.value.rttMs,
            )
            if (snap != null) {
                _arenaState.value = snap
            }
        }

        // Neon Pong 50Hz state stream from PC authoritative physics engine.
        ConnektClient.channel("pong_state").onMessage { msg ->
            val nowEl = android.os.SystemClock.elapsedRealtime()
            val snap = PongSnapshot.parse(
                json = msg.text,
                seq = pongSeq.getAndIncrement(),
                myPeerId = ConnektClient.peerId,
                nowElapsedMs = nowEl,
                prevRtt = _pongState.value.rttMs,
            )
            if (snap != null) {
                _pongState.value = snap
            }
        }

        // Observe all incoming unidirectional DATA messages.
        ConnektClient.onAnyMessage { msg ->
            if (msg.channel == "game_state" || msg.channel == "game_in" || msg.channel == "pong_state" || msg.channel == "pong_in") return@onAnyMessage
            val byteLen = msg.bytes.size
            val preview = if (byteLen <= 4096) {
                msg.text.take(240)
            } else {
                "Binary payload (${formatBytes(byteLen)})"
            }
            recordLog(
                direction = LogDirection.IN_DATA,
                channel = msg.channel,
                peer = msg.src,
                summary = preview,
                sizeBytes = byteLen.toLong(),
            )
        }

        // Demo RPC 1: echo back payload with this app's flavor prefix.
        ConnektClient.channel("echo").onRequest { req ->
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "echo",
                peer = req.src,
                summary = req.text.take(200),
                sizeBytes = req.bytes.size.toLong(),
            )
            Payload.of("${BuildConfig.DEMO_LABEL}-echo:${req.text}")
        }

        // Demo RPC 2: return live Android device & app metadata.
        ConnektClient.channel("device_info").onRequest { req ->
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "device_info",
                peer = req.src,
                summary = "Requested device metadata",
            )
            val state = ConnektClient.state.value
            val activeTransport = (state as? ConnectionState.Connected)?.activeTransport?.wireName ?: "none"
            val transports = (state as? ConnectionState.Connected)?.allTransports?.map { it.wireName }.orEmpty()
            val json = JSONObject().apply {
                put("label", BuildConfig.DEMO_LABEL)
                put("peer_id", ConnektClient.peerId)
                put("package_name", packageName)
                put("model", Build.MODEL)
                put("manufacturer", Build.MANUFACTURER)
                put("sdk_int", Build.VERSION.SDK_INT)
                put("active_transport", activeTransport)
                put("transports", JSONArray(transports))
            }.toString()
            Payload.of(json)
        }

        // Demo RPC 3: peer-to-peer relay test calling `echo` on another peer through PC Hub.
        ConnektClient.channel("relay_test").onRequest { req ->
            val obj = JSONObject(req.text)
            val target = obj.getString("target")
            val text = obj.optString("text", "ping-from-${BuildConfig.DEMO_LABEL}")
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "relay_test",
                peer = req.src,
                summary = "Relaying echo to $target: '$text'",
            )
            val peerResp = ConnektClient.channel("echo").requestTo(target, text, timeoutMs = 4_000L)
            recordLog(
                direction = LogDirection.OUT_REQ,
                channel = "echo",
                peer = target,
                summary = "Relay reply: ${peerResp.text.take(160)}",
                sizeBytes = peerResp.size.toLong(),
            )
            peerResp
        }

        // Demo RPC 4: trigger pushing a unidirectional DATA log back to PC.
        ConnektClient.channel("trigger_log").onRequest { req ->
            ConnektClient.channel("log").send("${BuildConfig.DEMO_LABEL}:${req.text}")
            recordLog(
                direction = LogDirection.OUT_DATA,
                channel = "log",
                peer = Target.PC,
                summary = "Triggered log: ${BuildConfig.DEMO_LABEL}:${req.text}",
            )
            Payload.of("ok")
        }

        // Demo RPC 5: benchmark sink verifying byte length and IEEE 802.3 CRC32 (up to 8 MB+).
        ConnektClient.channel("bench_sink").onRequest { req ->
            val bytes = req.bytes
            val crc = crc32Hex(bytes)
            recordInboundBenchPacket(req.src, bytes.size, "upload", true)
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "bench_sink",
                peer = req.src,
                summary = "Verified ${formatBytes(bytes.size)} (crc32=$crc)",
                sizeBytes = bytes.size.toLong(),
            )
            val reply = JSONObject().apply {
                put("bytes", bytes.size)
                put("crc32", crc)
            }.toString()
            Payload.of(reply)
        }

        // Demo RPC 6: binary benchmark echo returning bytes verbatim.
        ConnektClient.channel("bench_echo").onRequest { req ->
            val bytes = req.bytes
            recordInboundBenchPacket(req.src, bytes.size, "roundtrip", true)
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "bench_echo",
                peer = req.src,
                summary = "Echoed ${formatBytes(bytes.size)}",
                sizeBytes = bytes.size.toLong(),
            )
            Payload.of(bytes)
        }

        // Demo RPC 7: remote control for SSE-style live event stream (`start` / `stop`).
        ConnektClient.channel("stream_ctl").onRequest { req ->
            val raw = req.text.trim()
            var action = raw.lowercase(Locale.US)
            var requestedRate = _streamRateHz.value
            if (raw.startsWith("{")) {
                val obj = JSONObject(raw)
                action = obj.optString("action", "start").lowercase(Locale.US)
                if (obj.has("rate_hz")) {
                    requestedRate = obj.optInt("rate_hz", requestedRate).coerceIn(1, 100)
                }
            }
            when (action) {
                "start" -> startLiveStream(requestedRate)
                "stop" -> stopLiveStream()
                else -> throw IllegalArgumentException("Unsupported stream_ctl action: $raw")
            }
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "stream_ctl",
                peer = req.src,
                summary = "Remote stream $action (${_streamRateHz.value} msg/s)",
            )
            val reply = JSONObject().apply {
                put("running", _streamRunning.value)
                put("rate_hz", _streamRateHz.value)
            }.toString()
            Payload.of(reply)
        }

        StreamReceipts.listen()

        // Demo Stream Handler: applies live `streamPolicy` on `meta["mime"]` (accepts or early-rejects),
        // computes streaming CRC32, and saves named files (<= 32 MiB) into cacheDir/connekt_received/.
        ConnektClient.channel("stream_demo").onStream { stream ->
            suspend fun recordResult(record: StreamRecord, error: String? = null) {
                _recentStreams.update { (listOf(record) + it).take(20) }
                try {
                    StreamReceipts.respond(stream.meta[StreamReceipts.ID], record, error)
                } catch (e: ConnektException) {
                    recordLog(LogDirection.ERROR, "stream_receipt", stream.src, "Receipt failed: ${e.message}")
                }
            }

            val mime = stream.meta["mime"].orEmpty().ifBlank { "application/octet-stream" }
            val filename = stream.meta["filename"].orEmpty().trim()
            val rejectReason = when {
                stream.meta["reject"] == "true" -> "rejected by meta flag"
                _streamPolicy.value == StreamPolicy.REJECT_VIDEO && mime == "video/mp4" ->
                    "video/mp4 rejected by policy"
                _streamPolicy.value == StreamPolicy.PNG_ONLY && mime != "image/png" ->
                    "only image/png accepted"
                else -> null
            }
            if (rejectReason != null) {
                stream.reject(rejectReason)
                val rec = StreamRecord(
                    id = entryIdSeq.getAndIncrement(),
                    timestamp = nowTimestamp(),
                    streamId = stream.streamId,
                    src = stream.src,
                    channel = stream.channel,
                    mime = mime,
                    filename = filename,
                    bytes = 0,
                    chunks = 0,
                    elapsedMs = 0.0,
                    status = "REJECTED",
                    ok = false,
                )
                recordResult(rec, rejectReason)
                recordLog(
                    direction = LogDirection.SYSTEM,
                    channel = "stream_demo",
                    peer = stream.src,
                    summary = "Rejected stream #${stream.streamId} ($mime): $rejectReason",
                )
                return@onStream
            }
            val startNs = System.nanoTime()
            var outFile: File? = null
            var fos: FileOutputStream? = null
            val maxSaveBytes = 32L * 1024 * 1024
            val stats = StreamStats { data, offset, length, total ->
                val file = fos ?: return@StreamStats
                if (total <= maxSaveBytes) {
                    file.write(data, offset, length)
                } else {
                    file.close()
                    fos = null
                    outFile?.delete()
                    outFile = null
                }
            }
            val expectedBytes = stream.meta["size"]?.toLongOrNull() ?: -1L
            val received = try {
                if (filename.isNotEmpty() && expectedBytes <= maxSaveBytes) {
                    val safeName = filename.replace(Regex("[^a-zA-Z0-9._-]"), "_").take(80)
                    val dir = File(cacheDir, "connekt_received").apply { mkdirs() }
                    outFile = File.createTempFile("in_", "_$safeName", dir)
                    fos = FileOutputStream(outFile)
                }
                stream.readTo(stats)
                checkFileSize(expectedBytes, stats.bytes)
                fos?.close()
                fos = null
                val elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0
                val crcHex = stats.crc32
                val savedPath = outFile?.absolutePath.orEmpty()
                StreamRecord(
                    id = entryIdSeq.getAndIncrement(),
                    timestamp = nowTimestamp(),
                    streamId = stream.streamId,
                    src = stream.src,
                    channel = stream.channel,
                    mime = mime,
                    filename = filename,
                    bytes = stats.bytes,
                    chunks = stats.chunks,
                    elapsedMs = elapsedMs,
                    crc32 = crcHex,
                    savedPath = savedPath,
                    status = "EOF",
                    ok = true,
                )
            } catch (t: Throwable) {
                stream.cancel("Receive failed")
                runCatching { fos?.close() }
                outFile?.delete()
                if (t is CancellationException) throw t
                val rec = StreamRecord(
                    id = entryIdSeq.getAndIncrement(),
                    timestamp = nowTimestamp(),
                    streamId = stream.streamId,
                    src = stream.src,
                    channel = stream.channel,
                    mime = mime,
                    filename = filename,
                    bytes = stats.bytes,
                    chunks = stats.chunks,
                    elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0,
                    status = "ERROR",
                    ok = false,
                )
                recordResult(rec, t.message ?: "Receive failed")
                recordLog(
                    direction = LogDirection.ERROR,
                    channel = "stream_demo",
                    peer = stream.src,
                    summary = "Stream #${stream.streamId} interrupted: ${t.message}",
                )
                return@onStream
            }
            // A failed receipt must not delete a successfully received file.
            recordResult(received)
            val namePrefix = if (filename.isNotEmpty()) "$filename, " else ""
            recordLog(
                direction = LogDirection.IN_DATA,
                channel = "stream_demo",
                peer = stream.src,
                summary = String.format(
                    Locale.US,
                    "Stream #%d EOF: %s%s (%d chunks, %.1f ms, crc=%s)",
                    stream.streamId,
                    namePrefix,
                    formatBytes(stats.bytes),
                    stats.chunks,
                    received.elapsedMs,
                    received.crc32,
                ),
                sizeBytes = stats.bytes,
            )
        }

        // Demo RPC 8: return latest received stream summary (for E2E CRC32 & byte-count verification).
        ConnektClient.channel("stream_last").onRequest {
            val last = _recentStreams.value.firstOrNull()
            val obj = JSONObject().apply {
                if (last == null) {
                    put("found", false)
                } else {
                    put("found", true)
                    put("stream_id", last.streamId)
                    put("src", last.src)
                    put("channel", last.channel)
                    put("mime", last.mime)
                    put("filename", last.filename)
                    put("bytes", last.bytes)
                    put("chunks", last.chunks)
                    put("crc32", last.crc32)
                    put("saved_path", last.savedPath)
                    put("status", last.status)
                    put("ok", last.ok)
                }
            }
            Payload.of(obj.toString())
        }

        // Demo RPC 9: push a binary stream back to the caller (or custom `target` for P2P/broadcast tests).
        ConnektClient.channel("stream_push").onRequest { req ->
            val obj = runCatching { JSONObject(req.text.ifBlank { "{}" }) }.getOrDefault(JSONObject())
            val kind = obj.optString("kind", "synthetic")
            val channel = obj.optString("channel", "stream_demo").ifBlank { "stream_demo" }
            val dst = obj.optString("target", "").ifBlank { req.src }
            if (kind == "live_frames") {
                val frames = obj.optInt("frames", 18).coerceIn(1, 60)
                val vName = obj.optString("filename", "phone_live.mp4").ifBlank { "phone_live.mp4" }
                val meta = mapOf(
                    "mode" to "live_frames",
                    "format" to "jpeg",
                    "filename" to vName,
                    "source" to BuildConfig.DEMO_LABEL,
                )
                val targets = if (dst.contains(",")) dst.split(",").map { it.trim() }.filter { it.isNotEmpty() } else listOf(dst)
                var sent = 0L
                withContext(Dispatchers.IO) {
                    ConnektClient.channel(channel).openStream(to = targets, meta = meta).writeToEnd { out ->
                        for (idx in 0 until frames) {
                            val jpeg = renderLiveTestJpegFrame(idx, frames)
                            val packet = LiveFrameCodec.encode(jpeg, idx * 1000, frames * 1000)
                            out.write(packet)
                            sent += packet.size
                            delay(45L)
                        }
                    }
                }
                val reply = JSONObject().apply {
                    put("ok", true)
                    put("status", "SENT")
                    put("frames", frames)
                    put("bytes", sent)
                    put("filename", vName)
                    put("channel", channel)
                    put("target", dst)
                }
                return@onRequest Payload.of(reply.toString())
            }
            val filename = obj.optString("filename", if (kind == "sample_png") "connekt-device-sample.png" else "device-stream.bin")
            val mime = obj.optString("mime", if (kind == "sample_png") "image/png" else "application/octet-stream")
            val payloadBytes = if (kind == "sample_png") {
                renderSamplePngBytes()
            } else {
                val sizeKb = obj.optInt("size_kb", 256).coerceIn(0, 8192)
                ByteArray(sizeKb * 1024) { idx -> ((idx * 37 + 13) and 0xFF).toByte() }
            }
            val crcHex = crc32Hex(payloadBytes)
            val meta = mapOf(
                "mime" to mime,
                "filename" to filename,
                "size" to payloadBytes.size.toString(),
                "source" to BuildConfig.DEMO_LABEL,
            )
            val result = StreamReceipts.push(channel, dst, meta, payloadBytes, crcHex)
            recordLog(
                direction = if (result.ok) LogDirection.OUT_DATA else LogDirection.ERROR,
                channel = channel,
                peer = dst,
                summary = if (result.ok) {
                    "Receiver confirmed $filename (${formatBytes(payloadBytes.size)}, crc=$crcHex)"
                } else {
                    "${result.status}: ${result.error}"
                },
                sizeBytes = payloadBytes.size.toLong(),
            )
            val reply = JSONObject().apply {
                put("ok", result.ok)
                put("status", result.status)
                put("bytes", payloadBytes.size)
                put("crc32", crcHex)
                put("mime", mime)
                put("filename", filename)
                put("error", result.error)
            }
            Payload.of(reply.toString())
        }

        // Demo RPC 10: return File Drop history on this peer (for live E2E verification).
        ConnektClient.channel("file_drop_list").onRequest {
            val arr = JSONArray()
            _fileDropItems.value.forEach { it ->
                arr.put(
                    JSONObject().apply {
                        put("direction", it.direction)
                        put("filename", it.filename)
                        put("mime", it.mime)
                        put("bytes", it.bytes)
                        put("peer", it.peerLabel)
                        put("uri", it.contentUri)
                    },
                )
            }
            Payload.of(arr.toString())
        }

        // Demo RPC 10b: trigger a verified sendFileTo from this device (supports Phone->PC & Phone->Phone E2E).
        ConnektClient.channel("file_drop_send").onRequest { req ->
            val params = runCatching { JSONObject(req.text) }.getOrElse { JSONObject() }
            val target = params.optString("target", Target.PC).ifBlank { Target.PC }
            val sizeMb = params.optInt("size_mb", 32).coerceIn(1, 512)
            val filename = params.optString("name", "mobile_test_${sizeMb}mb.bin").ifBlank { "mobile_test_${sizeMb}mb.bin" }
            val mutateMid = params.optBoolean("mutate_mid", false)
            val timeoutMs = params.optLong("timeout_ms", 120_000L).coerceAtLeast(5_000L)
            val testFile = File(cacheDir, "connekt_e2e_${sizeMb}mb.bin")
            val expectedBytes = sizeMb.toLong() * 1024L * 1024L
            withContext(Dispatchers.IO) {
                if (!testFile.isFile || testFile.length() != expectedBytes) {
                    FileOutputStream(testFile).use { out ->
                        val block = ByteArray(256 * 1024)
                        var remaining = expectedBytes
                        var blockIdx = 0
                        while (remaining > 0L) {
                            val toWrite = minOf(block.size.toLong(), remaining).toInt()
                            for (i in 0 until toWrite) {
                                block[i] = ((i * 31 + blockIdx * 17 + 7) % 251).toByte()
                            }
                            out.write(block, 0, toWrite)
                            remaining -= toWrite
                            blockIdx += 1
                        }
                    }
                }
                if (mutateMid) {
                    java.io.RandomAccessFile(testFile, "rw").use { raf ->
                        raf.seek(expectedBytes / 2L)
                        val b = raf.read()
                        raf.seek(expectedBytes / 2L)
                        raf.write(b xor 0xFF)
                    }
                }
            }
            val startNs = System.nanoTime()
            var lastProg: FileProgress? = null
            var xferDoneNs = 0L
            val receipt = ConnektClient.channel("file_drop").sendFileTo(
                to = target,
                source = testFile,
                name = filename,
                timeoutMs = timeoutMs,
            ) { p ->
                lastProg = p
                if (p.stage == "confirming" && xferDoneNs == 0L) {
                    xferDoneNs = System.nanoTime()
                }
            }
            val totalMs = (System.nanoTime() - startNs) / 1_000_000.0
            val xferMs = if (xferDoneNs > 0L) (xferDoneNs - startNs) / 1_000_000.0 else totalMs
            val byPathJson = JSONObject()
            lastProg?.byPath?.forEach { (k, v) ->
                byPathJson.put(k, JSONObject().put("bytes", v.bytes).put("bytes_per_sec", v.bytesPerSec))
            }
            val reply = JSONObject().apply {
                put("ok", true)
                put("id", receipt.id)
                put("name", receipt.name)
                put("size", receipt.size)
                put("sha256", receipt.sha256)
                put("xfer_ms", xferMs)
                put("total_ms", totalMs)
                put("resumed_bytes", lastProg?.resumedBytes ?: 0L)
                put("segments", lastProg?.segments?.size ?: 0)
                put("by_path", byPathJson)
            }
            Payload.of(reply.toString())
        }

        // Demo RPC 11: return live Video Stream status (for live E2E verification).
        ConnektClient.channel("video_stream_status").onRequest {
            val s = _videoStreamState.value
            val obj = JSONObject().apply {
                put("session_id", s.sessionId)
                put("role", s.role.name)
                put("filename", s.filename)
                put("peer", s.peerLabel)
                put("frame_seq", s.frameSeq)
                put("fps", s.fps)
                put("mbps", s.mbps)
                put("video_width", s.videoWidth)
                put("video_height", s.videoHeight)
                put("position_ms", s.positionMs)
                put("duration_ms", s.durationMs)
            }
            Payload.of(obj.toString())
        }

        // Video Stream receiver (`video_stream` channel): real-time live frame decoder (zero MediaPlayer).
        ConnektClient.channel("video_stream").onStream { stream ->
            val rawName = stream.meta["filename"].orEmpty().trim()
            val safeName = sanitizeFileName(rawName, "live_video")
            val fromLabel = resolvePeerLabel(stream.src)
            clearVideoStream()
            val sid = entryIdSeq.getAndIncrement()

            _videoStreamState.value = VideoStreamState(
                sessionId = sid,
                role = VideoStreamRole.RECEIVING,
                filename = safeName,
                peerLabel = fromLabel,
            )
            // Bring user straight into Video Stream scene if not already viewing it.
            _sceneSync.value = SceneSyncEvent(
                scene = MiniAppScene.VIDEO_STREAM,
                from = fromLabel,
                nonce = entryIdSeq.getAndIncrement(),
            )

            val decodeQueue = Channel<RawLiveFrame>(Channel.CONFLATED)
            val parser = LiveFrameParser()
            var windowStartNs = System.nanoTime()
            var windowBytes = 0L
            var windowFrames = 0
            var seq = 0L

            val decodeJob = appScope.launch(Dispatchers.Default) {
                for (raw in decodeQueue) {
                    val bmp = BitmapFactory.decodeByteArray(raw.jpegBytes, 0, raw.jpegBytes.size) ?: continue
                    seq += 1
                    windowFrames += 1
                    val nowNs = System.nanoTime()
                    val elapsedS = (nowNs - windowStartNs) / 1_000_000_000.0
                    var nextFps: Double? = null
                    var nextMbps: Double? = null
                    if (elapsedS >= 0.5) {
                        nextFps = windowFrames / elapsedS
                        nextMbps = (windowBytes / (1024.0 * 1024.0)) / elapsedS
                        windowStartNs = nowNs
                        windowFrames = 0
                        windowBytes = 0L
                    }
                    _videoStreamState.update { cur ->
                        if (cur.sessionId != sid) cur else cur.copy(
                            frame = bmp,
                            frameSeq = seq,
                            fps = nextFps ?: cur.fps,
                            mbps = nextMbps ?: cur.mbps,
                            videoWidth = bmp.width,
                            videoHeight = bmp.height,
                            positionMs = raw.posMs,
                            durationMs = if (raw.durMs > 0) raw.durMs else cur.durationMs,
                        )
                    }
                }
            }
            videoReceiveDecodeJob = decodeJob

            try {
                stream.chunks.collect { chunk ->
                    val data = chunk.bytes
                    windowBytes += data.size
                    parser.feed(data) { rawFrame ->
                        decodeQueue.trySend(rawFrame)
                    }
                }
            } catch (_: Throwable) {
                // Stream cancelled or closed by sender.
            } finally {
                decodeQueue.close()
                decodeJob.cancel()
                if (_videoStreamState.value.sessionId == sid) {
                    _videoStreamState.value = VideoStreamState()
                }
            }
        }

        // Cross-device full navigation & feature sync (`scene_sync` channel, silent).
        ConnektClient.channel("scene_sync").onMessage { msg ->
            if (msg.src == ConnektClient.peerId) return@onMessage
            val obj = runCatching { JSONObject(msg.text) }.getOrNull() ?: return@onMessage
            val tabWire = obj.optString("tab", "").ifBlank { null }
            val sceneId = obj.optString("scene", "")
            val scene = MiniAppScene.entries.firstOrNull { it.wireId == sceneId }
            val benchMode = obj.optString("bench_mode", "").ifBlank { null }
            val apiLang = obj.optString("api_lang", "").ifBlank { null }
            if (scene == MiniAppScene.HOME || (tabWire != null && tabWire != "apps")) {
                clearVideoStream()
            }
            if (tabWire != null) curTabWire = tabWire
            if (scene != null) curSceneWire = scene.wireId
            if (benchMode != null) curBenchModeWire = benchMode
            if (apiLang != null) curApiLangWire = apiLang
            _navSync.value = NavSyncEvent(
                tab = tabWire,
                scene = scene,
                benchMode = benchMode,
                apiLang = apiLang,
                from = resolvePeerLabel(msg.src),
                nonce = entryIdSeq.getAndIncrement(),
            )
        }

        // Bench live start/stop sync (`bench_sync` channel): receiver displays live metrics and restores on stop.
        ConnektClient.channel("bench_sync").onMessage { msg ->
            if (msg.src == ConnektClient.peerId) return@onMessage
            val obj = runCatching { JSONObject(msg.text) }.getOrNull() ?: return@onMessage
            val kind = obj.optString("kind", "")
            val st = obj.optString("state", "")
            if (kind == "throughput" && st == "stop") {
                inboundBenchWatchdog?.cancel()
                inboundBenchStartNs = 0L
                _inboundBench.value = InboundBenchState()
            } else if (kind == "events" && st == "stop") {
                liveEventsRxWatchdog?.cancel()
                _liveEventsRx.value = LiveEventRxState()
            } else if (kind == "events" && st == "start") {
                val from = obj.optString("from", resolvePeerLabel(msg.src)).ifBlank { resolvePeerLabel(msg.src) }
                _liveEventsRx.update { it.copy(active = true, lastFrom = from) }
            }
        }

        // Cross-device theme sync (`theme_sync` channel): toggling dark/light updates every connected device silently.
        ConnektClient.channel("theme_sync").onMessage { msg ->
            if (msg.src == ConnektClient.peerId) return@onMessage
            val theme = runCatching { JSONObject(msg.text).optString("theme", "") }.getOrDefault("")
            if (theme != "dark" && theme != "light") return@onMessage
            val dark = theme == "dark"
            currentDarkTheme = dark
            _themeSync.value = ThemeSyncEvent(
                dark = dark,
                from = resolvePeerLabel(msg.src),
                nonce = entryIdSeq.getAndIncrement(),
            )
        }

        // Demo RPC 12b: remote control for continuous throughput benchmark (for live E2E verification).
        ConnektClient.channel("bench_ctl").onRequest { req ->
            val obj = runCatching { JSONObject(req.text.ifBlank { "{}" }) }.getOrDefault(JSONObject())
            val act = obj.optString("action", "stop")
            val dst = obj.optString("target", Target.PC).ifBlank { Target.PC }
            val kb = obj.optInt("size_kb", 1024).coerceIn(64, 4096)
            if (act == "start") {
                startContinuousBenchmark(dst, kb, BenchmarkMode.UPLOAD)
            } else {
                stopContinuousBenchmark()
            }
            Payload.of(JSONObject().put("running", _continuousBench.value.running).toString())
        }

        // Demo RPC 12: return live UI, theme, name, transport & bench state (for live E2E verification).
        ConnektClient.channel("theme_state").onRequest {
            val rx = _liveEventsRx.value
            val inBench = _inboundBench.value
            val conn = ConnektClient.state.value as? ConnectionState.Connected
            val obj = JSONObject().apply {
                put("dark", currentDarkTheme)
                put("my_name", _myName.value)
                put("tab", curTabWire)
                put("scene", curSceneWire)
                put("bench_mode", curBenchModeWire)
                put("api_lang", curApiLangWire)
                put("active_transport", conn?.activeTransport?.wireName ?: "")
                put("all_transports", JSONArray(conn?.allTransports?.map { it.wireName }.orEmpty()))
                put("cached_lan_urls", JSONArray(ConnektClient.transports.cachedLanUrls()))
                put("rx_active", rx.active)
                put("rx_total", rx.total)
                put("rx_hz", rx.rateHz)
                put("rx_from", rx.lastFrom)
                put("inbound_bench_active", inBench.active)
                put("inbound_bench_mbps", inBench.currentMbps)
                put("inbound_bench_total", inBench.totalBytes)
                put("bench_continuous", _continuousBench.value.running)
                put("bench_mbps", _continuousBench.value.currentMbps)
                put("stream_running", _streamRunning.value)
            }
            Payload.of(obj.toString())
        }

        // Live Events receiver (`live_events` channel): displays real-time incoming events and auto-restores on idle.
        ConnektClient.channel("live_events").onMessage { msg ->
            if (msg.src == ConnektClient.peerId) return@onMessage
            val fromLabel = resolvePeerLabel(msg.src)
            val obj = runCatching { JSONObject(msg.text) }.getOrNull()
            val seq = obj?.optLong("seq", 0L) ?: 0L
            val summary = if (obj != null) {
                val load = obj.optString("load", "")
                val ts = obj.optString("ts", nowTimestamp())
                "seq=$seq  ts=$ts${if (load.isNotEmpty()) "  load=$load" else ""}"
            } else {
                msg.text.take(120)
            }
            rxWindowCount += 1L
            val nowNs = System.nanoTime()
            val dt = (nowNs - rxWindowStartNs) / 1_000_000_000.0
            var nextHz: Double? = null
            if (dt >= 0.5) {
                nextHz = rxWindowCount / dt
                rxWindowStartNs = nowNs
                rxWindowCount = 0L
            }
            val item = LiveEventItem(
                id = entryIdSeq.getAndIncrement(),
                direction = "in",
                seq = seq,
                peerLabel = fromLabel,
                channel = "live_events",
                summary = summary,
                timestamp = nowTimestamp(),
            )
            _liveEventsRx.update { cur ->
                cur.copy(
                    active = true,
                    total = cur.total + 1L,
                    rateHz = nextHz ?: cur.rateHz,
                    lastFrom = fromLabel,
                    recent = (listOf(item) + cur.recent).take(25),
                )
            }
            liveEventsRxWatchdog?.cancel()
            liveEventsRxWatchdog = appScope.launch {
                delay(1_800L)
                _liveEventsRx.value = LiveEventRxState()
            }
        }

        // First-class verified multipath + auto-resume file receiver (`file_drop` channel).
        ConnektClient.channel("file_drop").onFile { incoming ->
            val fromLabel = resolvePeerLabel(incoming.src)
            val safeName = sanitizeFileName(incoming.name, "file_${incoming.id.take(8)}.bin")
            val mime = incoming.mime.orEmpty().ifBlank { "application/octet-stream" }
            val startNs = System.nanoTime()
            var lastProgress: FileProgress? = null
            try {
                val inboxDir = File(filesDir, "connekt/file_drop").apply { mkdirs() }
                val savedFile = incoming.saveTo(inboxDir) { p ->
                    lastProgress = p
                    val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                    val totalBps = p.byPath.values.sumOf { it.bytesPerSec }
                    val mbps = if (totalBps > 0L) {
                        totalBps / (1024.0 * 1024.0)
                    } else {
                        ((p.bytes - p.resumedBytes).coerceAtLeast(0L) / (1024.0 * 1024.0)) / elapsedS
                    }
                    val total = p.totalBytes ?: incoming.size ?: 0L
                    val frac = if (total > 0L) (p.bytes.toFloat() / total.toFloat()).coerceIn(0f, 1f) else 0f
                    _fileDropProgress.value = FileDropProgress(
                        title = "$safeName <- $fromLabel",
                        fraction = frac,
                        rateLabel = String.format(Locale.US, "%.1f MB/s", mbps),
                        stage = p.stage,
                        bytes = p.bytes,
                        totalBytes = total,
                        resumedBytes = p.resumedBytes,
                        byPath = p.byPath,
                        segments = p.segments,
                        onCancel = if (p.stage == "queued" || p.stage == "sending") ({ p.cancel() }) else null,
                    )
                }
                val contentUri = withContext(Dispatchers.IO) {
                    runCatching {
                        val sink = openDownloadSink(savedFile.name, mime)
                        try {
                            savedFile.inputStream().use { input ->
                                input.copyTo(sink.out, 64 * 1024)
                            }
                            sink.finish()
                            sink.uri.toString()
                        } catch (t: Throwable) {
                            runCatching { sink.abort() }
                            throw t
                        }
                    }.getOrElse {
                        FileProvider.getUriForFile(
                            this@DemoApp,
                            "${packageName}.fileprovider",
                            savedFile,
                        ).toString()
                    }
                }
                val received = savedFile.length()
                val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                val mbps = (received / (1024.0 * 1024.0)) / elapsedS
                val summary = formatPathSummary(lastProgress, received)
                val item = FileDropItem(
                    id = entryIdSeq.getAndIncrement(),
                    direction = "in",
                    filename = savedFile.name,
                    mime = mime,
                    bytes = received,
                    mbps = mbps,
                    peerLabel = fromLabel,
                    contentUri = contentUri,
                    pathSummary = summary,
                )
                _fileDropItems.update { (listOf(item) + it).take(30) }
                recordLog(
                    direction = LogDirection.IN_DATA,
                    channel = "file_drop",
                    peer = incoming.src,
                    summary = "Saved ${savedFile.name} (${formatBytes(received)})" +
                        if (summary.isNotBlank()) " [$summary]" else "",
                    sizeBytes = received,
                )
            } catch (t: Throwable) {
                recordLog(
                    direction = LogDirection.ERROR,
                    channel = "file_drop",
                    peer = incoming.src,
                    summary = "File Drop receive failed: ${t.message}",
                )
            } finally {
                _fileDropProgress.value = null
            }
        }

        // Legacy raw stream File Drop receiver (`file_drop` channel) for Web Demo browser compatibility.
        ConnektClient.channel("file_drop").onStream { stream ->
            val mime = stream.meta["mime"].orEmpty().ifBlank { "application/octet-stream" }
            val rawName = stream.meta["filename"].orEmpty().trim()
            val safeName = sanitizeFileName(rawName, "file_${stream.streamId}.bin")
            val expectedBytes = stream.meta["size"]?.toLongOrNull() ?: -1L
            val fromLabel = resolvePeerLabel(stream.src)
            val startNs = System.nanoTime()
            var received = 0L
            var sink: DownloadSink? = null
            try {
                sink = withContext(Dispatchers.IO) { openDownloadSink(safeName, mime) }
                stream.chunks.collect { chunk ->
                    val data = chunk.bytes
                    withContext(Dispatchers.IO) { sink.out.write(data) }
                    received += data.size
                    val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                    val mbps = (received / (1024.0 * 1024.0)) / elapsedS
                    val frac = if (expectedBytes > 0L) (received.toFloat() / expectedBytes.toFloat()).coerceIn(0f, 1f) else 1f
                    _fileDropProgress.value = FileDropProgress(
                        title = "$safeName <- $fromLabel",
                        fraction = frac,
                        rateLabel = String.format(Locale.US, "%.1f MB/s", mbps),
                    )
                }
                checkFileSize(expectedBytes, received)
                withContext(Dispatchers.IO) { sink.finish() }
                val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                val mbps = (received / (1024.0 * 1024.0)) / elapsedS
                val item = FileDropItem(
                    id = entryIdSeq.getAndIncrement(),
                    direction = "in",
                    filename = safeName,
                    mime = mime,
                    bytes = received,
                    mbps = mbps,
                    peerLabel = fromLabel,
                    contentUri = sink.uri.toString(),
                )
                _fileDropItems.update { (listOf(item) + it).take(30) }
                recordLog(
                    direction = LogDirection.IN_DATA,
                    channel = "file_drop",
                    peer = stream.src,
                    summary = "Saved $safeName (${formatBytes(received)})",
                    sizeBytes = received,
                )
            } catch (t: Throwable) {
                stream.cancel("File save failed")
                runCatching { sink?.abort() }
                recordLog(
                    direction = LogDirection.ERROR,
                    channel = "file_drop",
                    peer = stream.src,
                    summary = "File Drop receive failed: ${t.message}",
                )
            } finally {
                _fileDropProgress.value = null
            }
        }

        // Enable toggle_test subscription by default so users can test disabling it via Subscription.cancel().
        setToggleHandlerEnabled(true)
    }

    @Synchronized
    fun setToggleHandlerEnabled(enabled: Boolean) {
        if (enabled && toggleSubscription == null) {
            toggleSubscription = ConnektClient.channel("toggle_test").onRequest { req ->
                recordLog(
                    direction = LogDirection.IN_REQ,
                    channel = "toggle_test",
                    peer = req.src,
                    summary = "Active handler replied to '${req.text.take(120)}'",
                    sizeBytes = req.bytes.size.toLong(),
                )
                Payload.of("${BuildConfig.DEMO_LABEL}-toggle-active:${req.text}")
            }
            _toggleHandlerEnabled.value = true
            recordLog(
                direction = LogDirection.SYSTEM,
                channel = "toggle_test",
                peer = "local",
                summary = "Registered onRequest handler",
            )
        } else if (!enabled && toggleSubscription != null) {
            toggleSubscription?.cancel()
            toggleSubscription = null
            _toggleHandlerEnabled.value = false
            recordLog(
                direction = LogDirection.SYSTEM,
                channel = "toggle_test",
                peer = "local",
                summary = "Cancelled subscription (calls now return NO_HANDLER)",
            )
        }
    }

    fun setStreamRate(rateHz: Int) {
        val clamped = rateHz.coerceIn(1, 60)
        _streamRateHz.value = clamped
        if (_streamRunning.value) {
            startLiveStream(clamped, _streamTarget.value)
        }
    }

    fun setStreamTarget(target: String) {
        _streamTarget.value = target
        if (_streamRunning.value) {
            startLiveStream(_streamRateHz.value, target)
        }
    }

    @Synchronized
    fun startLiveStream(rateHz: Int = _streamRateHz.value, target: String = _streamTarget.value) {
        // Strictly mutually exclusive with Throughput benchmark.
        stopContinuousBenchmark()
        streamJob?.cancel()
        val clamped = rateHz.coerceIn(1, 60)
        _streamRateHz.value = clamped
        _streamTarget.value = target
        _streamRunning.value = true

        val intervalMs = (1000L / clamped).coerceAtLeast(16L)
        val dstLabel = resolvePeerLabel(target)
        postBenchSync("events", "start", target)
        recordLog(
            direction = LogDirection.SYSTEM,
            channel = "live_events",
            peer = target,
            summary = "Started live event stream -> $dstLabel at $clamped msg/s",
        )

        streamJob = appScope.launch {
            var seq = 0L
            while (isActive) {
                seq++
                val ts = nowTimestamp()
                val load = String.format(Locale.US, "%.2f", 0.25 + ((seq * 13) % 60) / 100.0)
                val payloadJson = JSONObject().apply {
                    put("seq", seq)
                    put("from", _myName.value)
                    put("to", dstLabel)
                    put("ts", ts)
                    put("load", load)
                }.toString()

                val posted = ConnektClient.channel("live_events").postTo(target, payloadJson)
                if (posted) {
                    _streamSentCount.update { it + 1 }
                    if (seq % 3L == 1L) {
                        emitPulse(LogDirection.OUT_DATA, target, "live_events", payloadJson.length.toLong())
                    }
                    val item = LiveEventItem(
                        id = entryIdSeq.getAndIncrement(),
                        direction = "out",
                        seq = seq,
                        peerLabel = dstLabel,
                        channel = "live_events",
                        summary = "seq=$seq  ts=$ts  load=$load",
                        timestamp = ts,
                    )
                    _liveEventsOut.update { (listOf(item) + it).take(25) }
                } else {
                    _streamDroppedCount.update { it + 1 }
                }
                delay(intervalMs)
            }
        }
    }

    @Synchronized
    fun stopLiveStream() {
        streamJob?.cancel()
        streamJob = null
        if (_streamRunning.value) {
            _streamRunning.value = false
            postBenchSync("events", "stop", _streamTarget.value)
            recordLog(
                direction = LogDirection.SYSTEM,
                channel = "live_events",
                peer = _streamTarget.value,
                summary = "Stopped live event stream (sent=${_streamSentCount.value}, dropped=${_streamDroppedCount.value})",
            )
        }
    }

    fun resetStreamCounters() {
        _streamSentCount.value = 0L
        _streamDroppedCount.value = 0L
        _liveEventsOut.value = emptyList()
        _liveEventsRx.value = LiveEventRxState()
    }

    @Synchronized
    fun startContinuousBenchmark(target: String, sizeKb: Int, mode: BenchmarkMode) {
        // Strictly mutually exclusive with Live Events.
        stopLiveStream()
        continuousBenchJob?.cancel()
        _benchRunning.value = true
        postBenchSync("throughput", "start", target)
        _continuousBench.value = ContinuousBenchStats(
            running = true,
            target = target,
            sizeKb = sizeKb,
            mode = mode,
            transport = currentTransportLabel(),
        )
        continuousBenchJob = appScope.launch(Dispatchers.Default) {
            val sizeBytes = sizeKb * 1024
            val payload = ByteArray(sizeBytes) { i -> ((i * 31 + 17) and 0xFF).toByte() }
            val expectedCrc = crc32Hex(payload)
            val startAllNs = System.nanoTime()
            var totalBytes = 0L
            var iter = 0
            try {
                while (isActive) {
                    val transport = currentTransportLabel()
                    val t0 = System.nanoTime()
                    val resp = ConnektClient.channel(mode.channel).requestTo(
                        to = target,
                        data = payload,
                        timeoutMs = 15_000L,
                    )
                    val elapsedMs = (System.nanoTime() - t0) / 1_000_000.0
                    val verified: Boolean
                    val roundBytes: Long
                    when (mode) {
                        BenchmarkMode.UPLOAD -> {
                            val obj = JSONObject(resp.text)
                            verified = obj.optInt("bytes", -1) == sizeBytes &&
                                obj.optString("crc32", "") == expectedCrc
                            roundBytes = sizeBytes.toLong()
                        }
                        BenchmarkMode.ROUND_TRIP -> {
                            verified = resp.size == sizeBytes && crc32Hex(resp.bytes) == expectedCrc
                            roundBytes = sizeBytes.toLong() * 2L
                        }
                    }
                    iter += 1
                    totalBytes += roundBytes
                    val curMbps = (roundBytes.toDouble() / (1024.0 * 1024.0)) / (elapsedMs / 1000.0).coerceAtLeast(0.001)
                    val allSec = ((System.nanoTime() - startAllNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                    val avgMbps = (totalBytes.toDouble() / (1024.0 * 1024.0)) / allSec
                    if (iter % 2 == 1) {
                        emitPulse(LogDirection.OUT_REQ, target, mode.channel, sizeBytes.toLong())
                    }
                    _continuousBench.update { cur ->
                        cur.copy(
                            running = true,
                            currentMbps = curMbps,
                            avgMbps = avgMbps,
                            totalBytes = totalBytes,
                            lastRttMs = elapsedMs,
                            iterations = iter,
                            verified = verified,
                            transport = transport,
                            samples = (cur.samples + curMbps).takeLast(32),
                            error = null,
                        )
                    }
                }
            } catch (t: Throwable) {
                if (isActive) {
                    _continuousBench.update { cur ->
                        cur.copy(running = false, error = t.message ?: t.javaClass.simpleName)
                    }
                }
            } finally {
                _benchRunning.value = false
                _continuousBench.update { cur -> cur.copy(running = false) }
            }
        }
    }

    @Synchronized
    fun stopContinuousBenchmark() {
        val dst = _continuousBench.value.target
        continuousBenchJob?.cancel()
        continuousBenchJob = null
        if (_continuousBench.value.running) {
            _continuousBench.update { it.copy(running = false) }
            _benchRunning.value = false
            postBenchSync("throughput", "stop", dst)
        }
    }

    suspend fun runBenchmark(
        target: String,
        sizeKb: Int,
        mode: BenchmarkMode,
    ): BenchResult {
        stopLiveStream()
        stopContinuousBenchmark()
        if (!_benchRunning.compareAndSet(false, true)) {
            return BenchResult(
                id = benchIdSeq.getAndIncrement(),
                timestamp = nowTimestamp(),
                target = target,
                transport = currentTransportLabel(),
                mode = mode,
                sizeKb = sizeKb,
                elapsedMs = 0.0,
                mbPerSec = 0.0,
                crc32 = "",
                verified = false,
                error = "Another benchmark is already running",
            )
        }

        return try {
            withContext(Dispatchers.Default) {
                val sizeBytes = sizeKb * 1024
                val payload = ByteArray(sizeBytes)
                for (i in 0 until sizeBytes) {
                    payload[i] = ((i * 31 + 17) and 0xFF).toByte()
                }
                val expectedCrc = crc32Hex(payload)
                val transport = currentTransportLabel()

                val startNs = System.nanoTime()
                val resp = ConnektClient.channel(mode.channel).requestTo(
                    to = target,
                    data = payload,
                    timeoutMs = 30_000L,
                )
                val elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0

                val verified: Boolean
                val totalBytes: Long
                when (mode) {
                    BenchmarkMode.UPLOAD -> {
                        val obj = JSONObject(resp.text)
                        verified = obj.optInt("bytes", -1) == sizeBytes &&
                            obj.optString("crc32", "") == expectedCrc
                        totalBytes = sizeBytes.toLong()
                    }
                    BenchmarkMode.ROUND_TRIP -> {
                        verified = resp.size == sizeBytes && crc32Hex(resp.bytes) == expectedCrc
                        totalBytes = sizeBytes.toLong() * 2L
                    }
                }

                val seconds = (elapsedMs / 1000.0).coerceAtLeast(0.001)
                val mbPerSec = (totalBytes.toDouble() / (1024.0 * 1024.0)) / seconds

                val result = BenchResult(
                    id = benchIdSeq.getAndIncrement(),
                    timestamp = nowTimestamp(),
                    target = target,
                    transport = transport,
                    mode = mode,
                    sizeKb = sizeKb,
                    elapsedMs = elapsedMs,
                    mbPerSec = mbPerSec,
                    crc32 = expectedCrc,
                    verified = verified,
                )
                _benchHistory.update { (listOf(result) + it).take(30) }
                recordLog(
                    direction = LogDirection.OUT_REQ,
                    channel = mode.channel,
                    peer = target,
                    summary = String.format(
                        Locale.US,
                        "%s %s via %s: %.2f MB/s (%.1f ms, %s)",
                        mode.channel,
                        formatBytes(sizeBytes),
                        transport,
                        mbPerSec,
                        elapsedMs,
                        if (verified) "CRC MATCH" else "CRC MISMATCH",
                    ),
                    sizeBytes = sizeBytes.toLong(),
                )
                result
            }
        } catch (t: Throwable) {
            val failed = BenchResult(
                id = benchIdSeq.getAndIncrement(),
                timestamp = nowTimestamp(),
                target = target,
                transport = currentTransportLabel(),
                mode = mode,
                sizeKb = sizeKb,
                elapsedMs = 0.0,
                mbPerSec = 0.0,
                crc32 = "",
                verified = false,
                error = t.message ?: t.javaClass.simpleName,
            )
            _benchHistory.update { (listOf(failed) + it).take(30) }
            recordLog(
                direction = LogDirection.ERROR,
                channel = mode.channel,
                peer = target,
                summary = "Benchmark failed: ${failed.error}",
            )
            failed
        } finally {
            _benchRunning.value = false
        }
    }

    fun clearBenchHistory() {
        _benchHistory.value = emptyList()
    }

    fun recordLog(
        direction: LogDirection,
        channel: String,
        peer: String,
        summary: String,
        sizeBytes: Long = 0L,
        targets: List<String> = emptyList(),
    ) {
        val entry = InspectorEntry(
            id = entryIdSeq.getAndIncrement(),
            timestamp = nowTimestamp(),
            direction = direction,
            channel = channel,
            peer = peer,
            summary = summary,
            sizeBytes = sizeBytes,
        )
        _logs.update { current -> (listOf(entry) + current).take(300) }
        if (direction == LogDirection.IN_DATA || direction == LogDirection.OUT_DATA ||
            direction == LogDirection.IN_REQ || direction == LogDirection.OUT_REQ
        ) {
            emitPulse(direction, peer, channel, sizeBytes, targets)
        }
    }

    fun emitPulse(
        direction: LogDirection,
        peer: String,
        channel: String,
        sizeBytes: Long = 0L,
        targets: List<String> = emptyList(),
    ) {
        val now = System.currentTimeMillis()
        val pulse = TrafficPulse(
            id = entryIdSeq.getAndIncrement(),
            direction = direction,
            peer = peer,
            channel = channel,
            sizeBytes = sizeBytes,
            createdAtMs = now,
            peers = targets,
        )
        _trafficPulses.update { current ->
            (current.filter { now - it.createdAtMs < 2_500L } + pulse).takeLast(12)
        }
    }

    fun clearLogs() {
        _logs.value = emptyList()
    }

    private fun resolvePeerLabel(peerId: String): String = displayNameFor(peerId)

    private fun sanitizeFileName(raw: String, fallback: String): String {
        val cleaned = raw
            .replace(Regex("[\\\\/:*?\"<>|\\p{Cntrl}]"), "_")
            .trimStart('.')
            .trim()
            .take(120)
        return cleaned.ifBlank { fallback }
    }

    private data class DownloadSink(
        val uri: Uri,
        val out: OutputStream,
        val finish: () -> Unit,
        val abort: () -> Unit,
    )

    private fun openDownloadSink(filename: String, mime: String): DownloadSink {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val resolver = contentResolver
            val dot = filename.lastIndexOf('.')
            val stem = if (dot > 0) filename.substring(0, dot) else filename
            val ext = if (dot > 0) filename.substring(dot) else ""
            val candidates = listOf(
                filename,
                "${stem}_${BuildConfig.DEMO_LABEL}$ext",
                "${stem}_${BuildConfig.DEMO_LABEL}_${System.currentTimeMillis() % 100000}$ext",
            )
            var lastErr: Throwable? = null
            for (candidate in candidates) {
                try {
                    val values = ContentValues().apply {
                        put(MediaStore.Downloads.DISPLAY_NAME, candidate)
                        put(MediaStore.Downloads.MIME_TYPE, mime)
                        put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/Connekt")
                        put(MediaStore.Downloads.IS_PENDING, 1)
                    }
                    val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                        ?: throw IllegalStateException("MediaStore insert returned null")
                    val out = try {
                        checkNotNull(resolver.openOutputStream(uri)) { "Failed to open MediaStore output stream" }
                    } catch (t: Throwable) {
                        runCatching { resolver.delete(uri, null, null) }
                        throw t
                    }
                    return DownloadSink(
                        uri = uri,
                        out = out,
                        finish = {
                            out.flush()
                            out.close()
                            val done = ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }
                            check(resolver.update(uri, done, null, null) == 1) { "Could not publish file" }
                        },
                        abort = {
                            runCatching { out.close() }
                            runCatching { resolver.delete(uri, null, null) }
                        },
                    )
                } catch (t: Throwable) {
                    lastErr = t
                }
            }
            // Final fallback to app-private Downloads dir via FileProvider if MediaStore rejects.
            val fallbackDir = File(getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "Connekt").apply { mkdirs() }
            val fallbackFile = File(fallbackDir, "${System.currentTimeMillis()}_$filename")
            val out = FileOutputStream(fallbackFile)
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", fallbackFile)
            return DownloadSink(
                uri = uri,
                out = out,
                finish = { out.flush(); out.close() },
                abort = { runCatching { out.close() }; fallbackFile.delete() },
            )
        } else {
            val dir = File(getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "Connekt").apply { mkdirs() }
            val file = File(dir, "${System.currentTimeMillis()}_$filename")
            val out = FileOutputStream(file)
            val uri = FileProvider.getUriForFile(this, "$packageName.fileprovider", file)
            return DownloadSink(
                uri = uri,
                out = out,
                finish = {
                    out.flush()
                    out.close()
                },
                abort = {
                    runCatching { out.close() }
                    file.delete()
                },
            )
        }
    }

    private fun checkFileSize(expected: Long, actual: Long) {
        check(expected < 0 || actual == expected) { "Expected $expected bytes, got $actual" }
    }

    private fun formatPathSummary(progress: FileProgress?, totalBytes: Long): String {
        if (progress == null || totalBytes <= 0L) return ""
        val parts = mutableListOf<String>()
        if (progress.resumedBytes > 0L) {
            parts.add("Resumed ${formatBytes(progress.resumedBytes)}")
        }
        val usbBytes = progress.byPath["usb"]?.bytes ?: 0L
        val lanBytes = progress.byPath["lan"]?.bytes ?: 0L
        if (usbBytes > 0L) {
            val pct = ((usbBytes * 100L) / totalBytes).coerceIn(1L, 100L)
            parts.add("USB $pct%")
        }
        if (lanBytes > 0L) {
            val pct = ((lanBytes * 100L) / totalBytes).coerceIn(1L, 100L)
            parts.add("Wi-Fi $pct%")
        }
        if (parts.isEmpty()) {
            progress.byPath.entries.firstOrNull()?.let { (k, v) ->
                if (v.bytes > 0L) parts.add("${k.uppercase(Locale.US)} ${formatBytes(v.bytes)}")
            }
        }
        return parts.joinToString(" | ")
    }

    private fun updateFileProgressFromSdk(
        title: String,
        p: FileProgress,
        startNs: Long,
        fallbackTotal: Long,
    ) {
        val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
        val totalBps = p.byPath.values.sumOf { it.bytesPerSec }
        val mbps = if (totalBps > 0L) {
            totalBps / (1024.0 * 1024.0)
        } else {
            ((p.bytes - p.resumedBytes).coerceAtLeast(0L) / (1024.0 * 1024.0)) / elapsedS
        }
        val total = p.totalBytes ?: fallbackTotal
        val frac = if (total > 0L) (p.bytes.toFloat() / total.toFloat()).coerceIn(0f, 1f) else 0f
        _fileDropProgress.value = FileDropProgress(
            title = title,
            fraction = frac,
            rateLabel = String.format(Locale.US, "%.1f MB/s", mbps),
            stage = p.stage,
            bytes = p.bytes,
            totalBytes = total,
            resumedBytes = p.resumedBytes,
            byPath = p.byPath,
            segments = p.segments,
            onCancel = if (p.stage == "queued" || p.stage == "sending") ({ p.cancel() }) else null,
        )
    }

    fun sendTestFileDrop(sizeMb: Int, target: String, targetLabel: String, onDone: (String) -> Unit) {
        appScope.launch(Dispatchers.IO) {
            try {
                val safeMb = sizeMb.coerceIn(1, 256)
                val testFile = File(cacheDir, "connekt_multipath_${safeMb}mb.bin")
                val expectedBytes = safeMb.toLong() * 1024L * 1024L
                if (!testFile.isFile || testFile.length() != expectedBytes) {
                    _fileDropProgress.value = FileDropProgress(
                        title = "Preparing ${safeMb} MB test file...",
                        fraction = 0f,
                        rateLabel = "Generating",
                        stage = "queued",
                        totalBytes = expectedBytes,
                    )
                    FileOutputStream(testFile).use { out ->
                        val block = ByteArray(256 * 1024)
                        var remaining = expectedBytes
                        var blockIdx = 0
                        while (remaining > 0L) {
                            val toWrite = minOf(block.size.toLong(), remaining).toInt()
                            for (i in 0 until toWrite) {
                                block[i] = ((i * 31 + blockIdx * 17 + 7) % 251).toByte()
                            }
                            out.write(block, 0, toWrite)
                            remaining -= toWrite
                            blockIdx += 1
                        }
                    }
                }
                val startNs = System.nanoTime()
                var lastProgress: FileProgress? = null
                val title = "${testFile.name} -> $targetLabel"
                val onProg: (FileProgress) -> Unit = { p ->
                    lastProgress = p
                    updateFileProgressFromSdk(title, p, startNs, expectedBytes)
                }
                val ch = ConnektClient.channel("file_drop")
                if (target == Target.ALL) {
                    val results = ch.broadcastFile(testFile, onProgress = onProg)
                    val okCount = results.count { it.status == "saved" }
                    if (okCount == 0) {
                        val firstErr = results.firstOrNull()?.error?.message ?: "No recipients saved file"
                        throw IllegalStateException(firstErr)
                    }
                } else {
                    ch.sendFileTo(target, testFile, onProgress = onProg)
                }
                val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                val mbps = (expectedBytes / (1024.0 * 1024.0)) / elapsedS
                val summary = formatPathSummary(lastProgress, expectedBytes)
                val item = FileDropItem(
                    id = entryIdSeq.getAndIncrement(),
                    direction = "out",
                    filename = testFile.name,
                    mime = "application/octet-stream",
                    bytes = expectedBytes,
                    mbps = mbps,
                    peerLabel = targetLabel,
                    pathSummary = summary,
                )
                _fileDropItems.update { (listOf(item) + it).take(30) }
                recordLog(
                    direction = LogDirection.OUT_DATA,
                    channel = "file_drop",
                    peer = target,
                    summary = "Sent ${testFile.name} (${formatBytes(expectedBytes)}) -> $targetLabel" +
                        if (summary.isNotBlank()) " [$summary]" else "",
                    sizeBytes = expectedBytes,
                )
                withContext(Dispatchers.Main) {
                    val detail = if (summary.isNotBlank()) " ($summary)" else ""
                    onDone("Sent ${testFile.name} to $targetLabel$detail")
                }
            } catch (t: Throwable) {
                recordLog(
                    direction = LogDirection.ERROR,
                    channel = "file_drop",
                    peer = target,
                    summary = "Test file send failed: ${t.message}",
                )
                withContext(Dispatchers.Main) { onDone("Send failed: ${t.message}") }
            } finally {
                _fileDropProgress.value = null
            }
        }
    }

    fun sendFileDropUri(uri: Uri, targets: List<String>, targetLabel: String, onDone: (String) -> Unit) {
        appScope.launch(Dispatchers.IO) {
            try {
                var filename = "shared_file.bin"
                var totalBytes = -1L
                contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
                    if (c.moveToFirst()) {
                        val nameIdx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                        val sizeIdx = c.getColumnIndex(OpenableColumns.SIZE)
                        if (nameIdx >= 0 && !c.isNull(nameIdx)) filename = c.getString(nameIdx)
                        if (sizeIdx >= 0 && !c.isNull(sizeIdx)) totalBytes = c.getLong(sizeIdx)
                    }
                }
                val mime = contentResolver.getType(uri).orEmpty().ifBlank { "application/octet-stream" }
                val startNs = System.nanoTime()
                var lastProgress: FileProgress? = null
                val title = "$filename -> $targetLabel"
                val onProg: (FileProgress) -> Unit = { p ->
                    lastProgress = p
                    updateFileProgressFromSdk(title, p, startNs, totalBytes.coerceAtLeast(0L))
                }
                val ch = ConnektClient.channel("file_drop")
                var sent = totalBytes.coerceAtLeast(0L)
                var usedLegacyStream = false
                try {
                    if (targets.size == 1 && targets[0] == Target.ALL) {
                        val results = ch.broadcastFile(uri, name = filename, mime = mime, onProgress = onProg)
                        val saved = results.firstOrNull { it.status == "saved" }?.receipt
                        if (saved != null) {
                            sent = saved.size
                        } else if (results.all { it.error?.code == ErrorCode.NO_HANDLER }) {
                            usedLegacyStream = true
                        } else {
                            throw results.firstOrNull()?.error ?: IllegalStateException("File send failed")
                        }
                    } else if (targets.size == 1) {
                        val receipt = ch.sendFileTo(targets[0], uri, name = filename, mime = mime, onProgress = onProg)
                        sent = receipt.size
                    } else {
                        val results = ch.sendFileTo(targets, uri, name = filename, mime = mime, onProgress = onProg)
                        val saved = results.firstOrNull { it.status == "saved" }?.receipt
                        if (saved != null) {
                            sent = saved.size
                        } else if (results.all { it.error?.code == ErrorCode.NO_HANDLER }) {
                            usedLegacyStream = true
                        } else {
                            throw results.firstOrNull()?.error ?: IllegalStateException("File send failed")
                        }
                    }
                } catch (e: ConnektException) {
                    if (e.code == ErrorCode.NO_HANDLER) {
                        usedLegacyStream = true
                    } else {
                        throw e
                    }
                }

                if (usedLegacyStream) {
                    // Fallback to legacy raw stream when peer only implements PC Web Demo's raw file_drop stream.
                    val meta = buildMap {
                        put("filename", filename)
                        put("mime", mime)
                        if (totalBytes >= 0) put("size", totalBytes.toString())
                        put("source", BuildConfig.DEMO_LABEL)
                    }
                    sent = 0L
                    val out = ch.openStream(to = targets, meta = meta)
                    try {
                        val input = contentResolver.openInputStream(uri)
                            ?: throw IllegalStateException("Cannot read selected file")
                        input.use { streamIn ->
                            val buf = ByteArray(64 * 1024)
                            while (true) {
                                val n = streamIn.read(buf)
                                if (n < 0) break
                                if (n == 0) continue
                                out.write(if (n == buf.size) buf else buf.copyOf(n))
                                sent += n
                                val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                                val mbps = (sent / (1024.0 * 1024.0)) / elapsedS
                                val frac = if (totalBytes > 0L) (sent.toFloat() / totalBytes.toFloat()).coerceIn(0f, 1f) else 1f
                                _fileDropProgress.value = FileDropProgress(
                                    title = title,
                                    fraction = frac,
                                    rateLabel = String.format(Locale.US, "%.1f MB/s", mbps),
                                    bytes = sent,
                                    totalBytes = totalBytes.coerceAtLeast(sent),
                                )
                            }
                        }
                        checkFileSize(totalBytes, sent)
                        out.close()
                    } catch (t: Throwable) {
                        out.abort("File transfer failed")
                        throw t
                    }
                }

                val elapsedS = ((System.nanoTime() - startNs) / 1_000_000_000.0).coerceAtLeast(0.001)
                val mbps = (sent / (1024.0 * 1024.0)) / elapsedS
                val summary = if (usedLegacyStream) "Legacy Stream" else formatPathSummary(lastProgress, sent)
                val item = FileDropItem(
                    id = entryIdSeq.getAndIncrement(),
                    direction = "out",
                    filename = filename,
                    mime = mime,
                    bytes = sent,
                    mbps = mbps,
                    peerLabel = targetLabel,
                    pathSummary = summary,
                )
                _fileDropItems.update { (listOf(item) + it).take(30) }
                recordLog(
                    direction = LogDirection.OUT_DATA,
                    channel = "file_drop",
                    peer = targets.joinToString(","),
                    summary = "Sent $filename (${formatBytes(sent)}) -> $targetLabel" +
                        if (summary.isNotBlank()) " [$summary]" else "",
                    sizeBytes = sent,
                )
                withContext(Dispatchers.Main) { onDone("Sent $filename to $targetLabel") }
            } catch (t: Throwable) {
                recordLog(
                    direction = LogDirection.ERROR,
                    channel = "file_drop",
                    peer = targets.joinToString(","),
                    summary = "File Drop send failed: ${t.message}",
                )
                withContext(Dispatchers.Main) { onDone("Send failed: ${t.message}") }
            } finally {
                _fileDropProgress.value = null
            }
        }
    }

    private fun renderLiveTestJpegFrame(idx: Int, total: Int): ByteArray {
        val w = 480
        val h = 270
        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bmp)
        canvas.drawColor(Color.parseColor("#111318"))
        val p = Paint(Paint.ANTI_ALIAS_FLAG)
        p.color = Color.parseColor("#FF5A1F")
        val frac = (idx + 1).toFloat() / total.coerceAtLeast(1).toFloat()
        canvas.drawRoundRect(24f, 200f, 24f + (w - 48f) * frac, 224f, 10f, 10f, p)
        p.color = Color.WHITE
        p.textSize = 36f
        p.typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
        canvas.drawText("LIVE ${BuildConfig.DEMO_LABEL} #${idx + 1}/$total", 28f, 128f, p)
        val out = ByteArrayOutputStream()
        bmp.compress(Bitmap.CompressFormat.JPEG, 76, out)
        bmp.recycle()
        return out.toByteArray()
    }

    private fun currentTransportLabel(): String {
        val state = ConnektClient.state.value
        return (state as? ConnectionState.Connected)?.activeTransport?.wireName ?: "offline"
    }

    private fun renderSamplePngBytes(): ByteArray {
        val w = 420
        val h = 220
        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bmp)
        canvas.drawColor(Color.parseColor("#0E0E10"))

        val cardPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.parseColor("#161619") }
        canvas.drawRoundRect(16f, 16f, (w - 16).toFloat(), (h - 16).toFloat(), 20f, 20f, cardPaint)

        val accentPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.parseColor("#FF5A1F") }
        canvas.drawRoundRect(34f, 36f, 44f, 96f, 5f, 5f, accentPaint)

        val titlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.parseColor("#F4F4F6")
            textSize = 30f
            typeface = Typeface.create(Typeface.SANS_SERIF, Typeface.BOLD)
        }
        canvas.drawText("Connekt ${BuildConfig.DEMO_NAME}", 60f, 64f, titlePaint)

        val subPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.parseColor("#9A9AA5")
            textSize = 18f
            typeface = Typeface.MONOSPACE
        }
        canvas.drawText("${Build.MODEL} / Android ${Build.VERSION.RELEASE}", 60f, 92f, subPaint)

        val badgePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.parseColor("#4ADE80")
            textSize = 16f
            typeface = Typeface.MONOSPACE
        }
        canvas.drawText("STREAMED OVER ${currentTransportLabel().uppercase(Locale.US)}", 36f, 144f, badgePaint)
        canvas.drawText("peer: ${ConnektClient.peerId.take(32)}", 36f, 170f, subPaint)
        canvas.drawText("time: ${nowTimestamp()}", 36f, 194f, subPaint)

        val out = ByteArrayOutputStream()
        bmp.compress(Bitmap.CompressFormat.PNG, 100, out)
        bmp.recycle()
        return out.toByteArray()
    }

    companion object {
        private val SAMPLE_ENDPOINTS = listOf(
            "GET" to "/api/v1/feed?page=1&limit=20",
            "POST" to "/api/v1/telemetry/batch",
            "GET" to "/api/v1/user/profile",
            "PUT" to "/api/v1/settings/sync",
            "GET" to "/api/v1/search?q=connekt+protocol",
            "POST" to "/api/v1/orders/checkout",
            "DELETE" to "/api/v1/cache/stale",
            "GET" to "/api/v1/assets/manifest.json",
        )

        private val SAMPLE_STATUSES = listOf(200, 200, 200, 201, 204, 200, 304, 404, 200, 500)

        fun crc32Hex(bytes: ByteArray): String {
            val crc = CRC32()
            crc.update(bytes)
            return String.format(Locale.US, "%08x", crc.value)
        }

        fun formatBytes(bytes: Int): String = formatBytes(bytes.toLong())

        fun formatBytes(bytes: Long): String {
            return when {
                bytes < 1024 -> "$bytes B"
                bytes < 1024 * 1024 -> String.format(Locale.US, "%.1f KB", bytes / 1024.0)
                else -> String.format(Locale.US, "%.2f MB", bytes / (1024.0 * 1024.0))
            }
        }

        private fun nowTimestamp(): String =
            SimpleDateFormat("HH:mm:ss.SSS", Locale.US).format(Date())
    }
}
