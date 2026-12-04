package com.adbcom.demo

import android.app.Application
import android.os.Build
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Payload
import com.adbcom.sdk.Subscription
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.ConnectionState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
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
    val sizeBytes: Int = 0,
)

data class TrafficPulse(
    val id: Long,
    val direction: LogDirection,
    val peer: String,
    val channel: String,
    val sizeBytes: Int,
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
    val bytes: Int,
    val chunks: Int,
    val elapsedMs: Double,
    val status: String,
    val ok: Boolean,
)

enum class BenchmarkMode(val label: String, val channel: String) {
    UPLOAD("Upload (bench_sink)", "bench_sink"),
    ROUND_TRIP("Round-Trip (bench_echo)", "bench_echo"),
}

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
        Adbcom.init(this) {
            enableAdb = true
            adbReversePort = 19527
            appName = "AdbCom ${BuildConfig.DEMO_NAME}"
        }

        recordLog(
            direction = LogDirection.SYSTEM,
            channel = "init",
            peer = Adbcom.peerId,
            summary = "SDK initialized as ${BuildConfig.DEMO_LABEL} (${Adbcom.peerId})",
        )

        // Observe all incoming unidirectional DATA messages.
        Adbcom.onAnyMessage { msg ->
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
                sizeBytes = byteLen,
            )
        }

        // Demo RPC 1: echo back payload with this app's flavor prefix.
        Adbcom.channel("echo").onRequest { req ->
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "echo",
                peer = req.src,
                summary = req.text.take(200),
                sizeBytes = req.bytes.size,
            )
            Payload.of("${BuildConfig.DEMO_LABEL}-echo:${req.text}")
        }

        // Demo RPC 2: return live Android device & app metadata.
        Adbcom.channel("device_info").onRequest { req ->
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "device_info",
                peer = req.src,
                summary = "Requested device metadata",
            )
            val state = Adbcom.state.value
            val activeTransport = (state as? ConnectionState.Connected)?.activeTransport?.wireName ?: "none"
            val transports = (state as? ConnectionState.Connected)?.allTransports?.map { it.wireName }.orEmpty()
            val json = JSONObject().apply {
                put("label", BuildConfig.DEMO_LABEL)
                put("peer_id", Adbcom.peerId)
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
        Adbcom.channel("relay_test").onRequest { req ->
            val obj = JSONObject(req.text)
            val target = obj.getString("target")
            val text = obj.optString("text", "ping-from-${BuildConfig.DEMO_LABEL}")
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "relay_test",
                peer = req.src,
                summary = "Relaying echo to $target: '$text'",
            )
            val peerResp = Adbcom.channel("echo").request(text, to = target, timeoutMs = 4_000L)
            recordLog(
                direction = LogDirection.OUT_REQ,
                channel = "echo",
                peer = target,
                summary = "Relay reply: ${peerResp.text.take(160)}",
                sizeBytes = peerResp.size,
            )
            peerResp
        }

        // Demo RPC 4: trigger pushing a unidirectional DATA log back to PC.
        Adbcom.channel("trigger_log").onRequest { req ->
            Adbcom.channel("log").send("${BuildConfig.DEMO_LABEL}:${req.text}")
            recordLog(
                direction = LogDirection.OUT_DATA,
                channel = "log",
                peer = Target.PC,
                summary = "Triggered log: ${BuildConfig.DEMO_LABEL}:${req.text}",
            )
            Payload.of("ok")
        }

        // Demo RPC 5: benchmark sink verifying byte length and IEEE 802.3 CRC32 (up to 8 MB+).
        Adbcom.channel("bench_sink").onRequest { req ->
            val bytes = req.bytes
            val crc = crc32Hex(bytes)
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "bench_sink",
                peer = req.src,
                summary = "Verified ${formatBytes(bytes.size)} (crc32=$crc)",
                sizeBytes = bytes.size,
            )
            val reply = JSONObject().apply {
                put("bytes", bytes.size)
                put("crc32", crc)
            }.toString()
            Payload.of(reply)
        }

        // Demo RPC 6: binary benchmark echo returning bytes verbatim.
        Adbcom.channel("bench_echo").onRequest { req ->
            val bytes = req.bytes
            recordLog(
                direction = LogDirection.IN_REQ,
                channel = "bench_echo",
                peer = req.src,
                summary = "Echoed ${formatBytes(bytes.size)}",
                sizeBytes = bytes.size,
            )
            Payload.of(bytes)
        }

        // Demo RPC 7: remote control for SSE-style live event stream (`start` / `stop`).
        Adbcom.channel("stream_ctl").onRequest { req ->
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

        // Demo Stream Handler: applies live `streamPolicy` on `meta["mime"]` (accepts or early-rejects).
        Adbcom.channel("stream_demo").onStream { stream ->
            val mime = stream.meta["mime"].orEmpty().ifBlank { "application/octet-stream" }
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
                    bytes = 0,
                    chunks = 0,
                    elapsedMs = 0.0,
                    status = "REJECTED",
                    ok = false,
                )
                _recentStreams.update { (listOf(rec) + it).take(20) }
                recordLog(
                    direction = LogDirection.SYSTEM,
                    channel = "stream_demo",
                    peer = stream.src,
                    summary = "Rejected stream #${stream.streamId} ($mime): $rejectReason",
                )
                return@onStream
            }
            val startNs = System.nanoTime()
            var totalBytes = 0
            var chunkCount = 0
            try {
                stream.chunks.collect { chunk ->
                    totalBytes += chunk.size
                    chunkCount++
                }
                val elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0
                val rec = StreamRecord(
                    id = entryIdSeq.getAndIncrement(),
                    timestamp = nowTimestamp(),
                    streamId = stream.streamId,
                    src = stream.src,
                    channel = stream.channel,
                    mime = mime,
                    bytes = totalBytes,
                    chunks = chunkCount,
                    elapsedMs = elapsedMs,
                    status = "EOF",
                    ok = true,
                )
                _recentStreams.update { (listOf(rec) + it).take(20) }
                recordLog(
                    direction = LogDirection.IN_DATA,
                    channel = "stream_demo",
                    peer = stream.src,
                    summary = String.format(
                        Locale.US,
                        "Stream #%d EOF: %s (%d chunks, %.1f ms, %s)",
                        stream.streamId,
                        formatBytes(totalBytes),
                        chunkCount,
                        elapsedMs,
                        mime,
                    ),
                    sizeBytes = totalBytes,
                )
            } catch (t: Throwable) {
                val rec = StreamRecord(
                    id = entryIdSeq.getAndIncrement(),
                    timestamp = nowTimestamp(),
                    streamId = stream.streamId,
                    src = stream.src,
                    channel = stream.channel,
                    mime = mime,
                    bytes = totalBytes,
                    chunks = chunkCount,
                    elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0,
                    status = "ERROR",
                    ok = false,
                )
                _recentStreams.update { (listOf(rec) + it).take(20) }
                recordLog(
                    direction = LogDirection.ERROR,
                    channel = "stream_demo",
                    peer = stream.src,
                    summary = "Stream #${stream.streamId} interrupted: ${t.message}",
                )
            }
        }

        // Enable toggle_test subscription by default so users can test disabling it via Subscription.cancel().
        setToggleHandlerEnabled(true)
    }

    @Synchronized
    fun setToggleHandlerEnabled(enabled: Boolean) {
        if (enabled && toggleSubscription == null) {
            toggleSubscription = Adbcom.channel("toggle_test").onRequest { req ->
                recordLog(
                    direction = LogDirection.IN_REQ,
                    channel = "toggle_test",
                    peer = req.src,
                    summary = "Active handler replied to '${req.text.take(120)}'",
                    sizeBytes = req.bytes.size,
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
        val clamped = rateHz.coerceIn(1, 100)
        _streamRateHz.value = clamped
        if (_streamRunning.value) {
            startLiveStream(clamped)
        }
    }

    @Synchronized
    fun startLiveStream(rateHz: Int = _streamRateHz.value) {
        streamJob?.cancel()
        val clamped = rateHz.coerceIn(1, 100)
        _streamRateHz.value = clamped
        _streamRunning.value = true

        val intervalMs = (1000L / clamped).coerceAtLeast(10L)
        recordLog(
            direction = LogDirection.SYSTEM,
            channel = "stream",
            peer = Target.PC,
            summary = "Started SSE-style live stream at $clamped msg/s",
        )

        streamJob = appScope.launch {
            var seq = 0L
            while (isActive) {
                seq++
                val endpoint = SAMPLE_ENDPOINTS[(seq % SAMPLE_ENDPOINTS.size).toInt()]
                val status = SAMPLE_STATUSES[((seq * 7) % SAMPLE_STATUSES.size).toInt()]
                val durationMs = 12 + ((seq * 19) % 240).toInt()
                val bodySize = 256 + ((seq * 521) % 24_576).toInt()

                val networkJson = JSONObject().apply {
                    put("seq", seq)
                    put("method", endpoint.first)
                    put("url", endpoint.second)
                    put("status", status)
                    put("duration_ms", durationMs)
                    put("size_bytes", bodySize)
                    put("app", BuildConfig.DEMO_LABEL)
                }.toString()

                val postedNet = Adbcom.channel("network").post(networkJson)
                if (postedNet) {
                    _streamSentCount.update { it + 1 }
                    if (seq % 3L == 1L) {
                        emitPulse(LogDirection.OUT_DATA, Target.PC, "network", networkJson.length)
                    }
                } else {
                    _streamDroppedCount.update { it + 1 }
                }

                if (seq % 4L == 0L) {
                    val heapMb = (Runtime.getRuntime().totalMemory() - Runtime.getRuntime().freeMemory()) / (1024 * 1024)
                    val logLine = "[${BuildConfig.DEMO_LABEL}] #$seq frame=${8 + (seq % 14)}ms heap=${heapMb}MB"
                    val postedLog = Adbcom.channel("log").post(logLine)
                    if (postedLog) {
                        _streamSentCount.update { it + 1 }
                    } else {
                        _streamDroppedCount.update { it + 1 }
                    }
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
            recordLog(
                direction = LogDirection.SYSTEM,
                channel = "stream",
                peer = Target.PC,
                summary = "Stopped live stream (sent=${_streamSentCount.value}, dropped=${_streamDroppedCount.value})",
            )
        }
    }

    fun resetStreamCounters() {
        _streamSentCount.value = 0L
        _streamDroppedCount.value = 0L
    }

    suspend fun runBenchmark(
        target: String,
        sizeKb: Int,
        mode: BenchmarkMode,
    ): BenchResult {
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
                val resp = Adbcom.channel(mode.channel).request(
                    data = payload,
                    to = target,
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
                    sizeBytes = sizeBytes,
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
        sizeBytes: Int = 0,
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
        sizeBytes: Int = 0,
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

    private fun currentTransportLabel(): String {
        val state = Adbcom.state.value
        return (state as? ConnectionState.Connected)?.activeTransport?.wireName ?: "offline"
    }

    companion object {
        private val SAMPLE_ENDPOINTS = listOf(
            "GET" to "/api/v1/feed?page=1&limit=20",
            "POST" to "/api/v1/telemetry/batch",
            "GET" to "/api/v1/user/profile",
            "PUT" to "/api/v1/settings/sync",
            "GET" to "/api/v1/search?q=adbcom+protocol",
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

        fun formatBytes(bytes: Int): String {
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
