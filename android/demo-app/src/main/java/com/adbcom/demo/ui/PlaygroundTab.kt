package com.adbcom.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.adbcom.demo.BuildConfig
import com.adbcom.demo.DemoApp
import com.adbcom.demo.InspectorEntry
import com.adbcom.demo.LogDirection
import com.adbcom.demo.StreamPolicy
import com.adbcom.demo.StreamRecord
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.AdbcomException
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.PeerInfo
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.util.Locale

private val CHANNEL_PRESETS = listOf("echo", "device_info", "log", "network", "toggle_test", "stream_demo")
private val SUB_CHANNELS = listOf("", "network", "log", "notice")
private val STREAM_MIMES = listOf("image/png", "application/octet-stream", "video/mp4")
private val STREAM_SIZES_KB = listOf(256, 1024, 4096)

private enum class SdkMethod(
    val label: String,
    val title: String,
    val summary: String,
    val cta: String,
) {
    REQUEST(
        label = "request()",
        title = "Coroutine RPC request",
        summary = "Suspends until the target replies or times out. Returns a Payload.",
        cta = "Run request()",
    ),
    REQUEST_ASYNC(
        label = "requestAsync()",
        title = "Callback RPC request",
        summary = "Non-coroutine callback API for Java or legacy Android callers.",
        cta = "Run requestAsync()",
    ),
    SEND(
        label = "send()",
        title = "Reliable one-way send",
        summary = "Suspends until written. Accepts 1 target, a list of peers, or Target.ALL.",
        cta = "Run send()",
    ),
    POST(
        label = "post()",
        title = "Non-blocking fire-and-forget",
        summary = "Returns Boolean immediately. Accepts 1 target, a list of peers, or Target.ALL.",
        cta = "Run post()",
    ),
    OPEN_STREAM(
        label = "openStream()",
        title = "Zero-copy multiplexed stream",
        summary = "0-RTT chunked stream with meta & backpressure. Supports 1 target, subset, or Target.ALL.",
        cta = "Run openStream()",
    ),
    ON_STREAM(
        label = "onStream()",
        title = "Receive & filter incoming streams",
        summary = "Inspect stream.meta first; reject unwanted streams early or collect chunks.",
        cta = "Send sample stream to peer",
    ),
    ON_REQUEST(
        label = "onRequest()",
        title = "Register RPC handler",
        summary = "Toggle the toggle_test handler live and test OK vs NO_HANDLER.",
        cta = "Test toggle_test on peer",
    ),
    ON_MESSAGE(
        label = "onMessage()",
        title = "Subscribe to incoming data",
        summary = "Listen to DATA frames pushed by PC or peers on a channel.",
        cta = "Send self-demo broadcast",
    ),
}

private data class CallResult(
    val ok: Boolean,
    val verb: String,
    val badge: String,
    val rttMs: Double?,
    val size: Int?,
    val body: String,
)

@Composable
fun PlaygroundTab(
    app: DemoApp,
    peers: List<PeerInfo>,
    logs: List<InspectorEntry>,
    selectedTarget: String,
    onTargetSelected: (String) -> Unit,
    toggleHandlerEnabled: Boolean,
    streamPolicy: StreamPolicy,
    recentStreams: List<StreamRecord>,
    onNotify: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val scope = rememberCoroutineScope()
    val clipboard = LocalClipboardManager.current

    var methodIdx by rememberSaveable { mutableIntStateOf(0) }
    var codeLangIdx by rememberSaveable { mutableIntStateOf(0) } // 0 = Kotlin, 1 = Java
    var channel by rememberSaveable { mutableStateOf("echo") }
    var payload by rememberSaveable { mutableStateOf("hello from ${BuildConfig.DEMO_NAME}") }
    var subFilter by rememberSaveable { mutableStateOf("") }
    var streamMime by rememberSaveable { mutableStateOf("image/png") }
    var streamSizeKb by rememberSaveable { mutableIntStateOf(256) }
    var multiTargets by rememberSaveable { mutableStateOf(listOf(selectedTarget)) }
    var busy by rememberSaveable { mutableStateOf(false) }
    var result by remember { mutableStateOf<CallResult?>(null) }

    val method = SdkMethod.entries[methodIdx]
    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    val isBroadcast = selectedTarget == Target.ALL
    val ch = channel.trim().ifEmpty { "echo" }

    // Keep multi-select in sync when the user taps a peer card on the Topology screen.
    LaunchedEffect(selectedTarget) {
        if (multiTargets.size <= 1) {
            multiTargets = listOf(selectedTarget)
        }
    }

    val validTargetIds = remember(otherPeers) {
        setOf(Target.PC, Target.ALL) + otherPeers.map { it.peerId }
    }
    val effectiveMultiTargets = remember(multiTargets, validTargetIds) {
        multiTargets.filter { it in validTargetIds }.ifEmpty { listOf(Target.PC) }
    }
    val isMultiMethod = method == SdkMethod.SEND || method == SdkMethod.POST || method == SdkMethod.OPEN_STREAM
    val snippetTargets = if (isMultiMethod) effectiveMultiTargets else listOf(selectedTarget)

    fun toggleMultiTarget(id: String) {
        val next = when {
            id == Target.ALL -> listOf(Target.ALL)
            effectiveMultiTargets == listOf(Target.ALL) -> listOf(id)
            id in effectiveMultiTargets -> {
                if (effectiveMultiTargets.size > 1) effectiveMultiTargets - id else effectiveMultiTargets
            }
            else -> effectiveMultiTargets + id
        }
        multiTargets = next
        if (next.size == 1) {
            onTargetSelected(next.first())
        }
    }

    val peerNames = remember(otherPeers) {
        otherPeers.associate { it.peerId to it.appName.ifBlank { it.packageName } }
    }

    val snippet = remember(
        method,
        codeLangIdx,
        snippetTargets,
        peerNames,
        ch,
        payload,
        subFilter,
        streamMime,
        streamSizeKb,
        streamPolicy,
        toggleHandlerEnabled,
    ) {
        buildAndroidSnippet(
            method = method,
            java = codeLangIdx == 1,
            targets = snippetTargets,
            peerNames = peerNames,
            channel = ch,
            payload = payload,
            subFilter = subFilter,
            streamMime = streamMime,
            streamSizeKb = streamSizeKb,
            streamPolicy = streamPolicy,
        )
    }

    fun doRequest(target: String = selectedTarget, targetCh: String = ch, body: String = payload) {
        scope.launch {
            busy = true
            val start = System.nanoTime()
            try {
                val reply = Adbcom.channel(targetCh).request(text = body, to = target, timeoutMs = 5_000L)
                val rtt = (System.nanoTime() - start) / 1_000_000.0
                result = CallResult(true, "request()", "OK", rtt, reply.size, prettyOrRaw(reply.text))
                app.recordLog(
                    LogDirection.OUT_REQ,
                    targetCh,
                    target,
                    String.format(Locale.US, "request %.1f ms -> %s", rtt, reply.text.take(140)),
                    reply.size,
                )
            } catch (t: Throwable) {
                result = CallResult(false, "request()", "Error", null, null, t.message ?: t.javaClass.simpleName)
                app.recordLog(LogDirection.ERROR, targetCh, target, "request failed: ${t.message}")
            } finally {
                busy = false
            }
        }
    }

    fun doRequestAsync() {
        busy = true
        val start = System.nanoTime()
        Adbcom.channel(ch).requestAsync(
            text = payload,
            to = selectedTarget,
            timeoutMs = 5_000L,
            onSuccess = { reply ->
                val rtt = (System.nanoTime() - start) / 1_000_000.0
                scope.launch(Dispatchers.Main.immediate) {
                    result = CallResult(true, "requestAsync()", "OK", rtt, reply.size, prettyOrRaw(reply.text))
                    busy = false
                }
                app.recordLog(
                    LogDirection.OUT_REQ,
                    ch,
                    selectedTarget,
                    String.format(Locale.US, "requestAsync %.1f ms -> %s", rtt, reply.text.take(140)),
                    reply.size,
                )
            },
            onError = { err ->
                scope.launch(Dispatchers.Main.immediate) {
                    result = CallResult(false, "requestAsync()", "Error", null, null, err.message ?: err.javaClass.simpleName)
                    busy = false
                }
                app.recordLog(LogDirection.ERROR, ch, selectedTarget, "requestAsync failed: ${err.message}")
            },
        )
    }

    fun doSend(targets: List<String> = effectiveMultiTargets, targetCh: String = ch, body: String = payload) {
        scope.launch {
            busy = true
            val isMany = targets.size > 1
            val logPeer = if (isMany) "${targets.size} targets" else targets.first()
            try {
                if (isMany) {
                    Adbcom.channel(targetCh).send(body, to = targets)
                } else {
                    Adbcom.channel(targetCh).send(body, to = targets.first())
                }
                val dstDesc = if (isMany) "${targets.size} recipients (${targets.joinToString(", ")})" else targets.first()
                result = CallResult(
                    ok = true,
                    verb = "send()",
                    badge = "Sent",
                    rttMs = null,
                    size = body.toByteArray().size,
                    body = "Delivered one DATA frame on \"$targetCh\" to $dstDesc.",
                )
                app.recordLog(
                    LogDirection.OUT_DATA,
                    targetCh,
                    logPeer,
                    if (isMany) "multicast(${targets.size}): ${body.take(110)}" else "send: ${body.take(120)}",
                    body.toByteArray().size,
                    targets = if (isMany) targets else emptyList(),
                )
            } catch (t: Throwable) {
                result = CallResult(false, "send()", "Error", null, null, t.message ?: t.javaClass.simpleName)
                app.recordLog(LogDirection.ERROR, targetCh, logPeer, "send failed: ${t.message}")
            } finally {
                busy = false
            }
        }
    }

    fun doPost(targets: List<String> = effectiveMultiTargets) {
        val isMany = targets.size > 1
        val logPeer = if (isMany) "${targets.size} targets" else targets.first()
        val ok = if (isMany) {
            Adbcom.channel(ch).post(payload, to = targets)
        } else {
            Adbcom.channel(ch).post(payload, to = targets.first())
        }
        result = CallResult(
            ok = ok,
            verb = "post()",
            badge = if (ok) "True" else "False",
            rttMs = null,
            size = payload.toByteArray().size,
            body = if (ok) {
                if (isMany) {
                    "Returned true: queued one multicast frame for ${targets.size} recipients."
                } else {
                    "Returned true: queued immediately without suspending."
                }
            } else {
                "Returned false: dropped because link is offline or queue is full."
            },
        )
        app.recordLog(
            if (ok) LogDirection.OUT_DATA else LogDirection.ERROR,
            ch,
            logPeer,
            if (isMany) "post(${targets.size})=$ok: ${payload.take(110)}" else "post=$ok: ${payload.take(120)}",
            payload.toByteArray().size,
            targets = if (ok && isMany) targets else emptyList(),
        )
    }

    fun doOpenStream(
        targets: List<String> = effectiveMultiTargets,
        mime: String = streamMime,
        sizeKb: Int = streamSizeKb,
    ) {
        scope.launch {
            busy = true
            val isMany = targets.size > 1
            val logPeer = if (isMany) "${targets.size} targets" else targets.first()
            val streamCh = if (ch == "echo") "stream_demo" else ch
            val start = System.nanoTime()
            try {
                val totalBytes = sizeKb * 1024
                val meta = mapOf(
                    "mime" to mime,
                    "size" to totalBytes.toString(),
                    "source" to BuildConfig.DEMO_NAME,
                )
                val stream = if (isMany) {
                    Adbcom.channel(streamCh).openStream(to = targets, meta = meta)
                } else {
                    Adbcom.channel(streamCh).openStream(to = targets.first(), meta = meta)
                }
                val chunkSize = 64 * 1024
                val totalChunks = (totalBytes + chunkSize - 1) / chunkSize
                val chunk = ByteArray(chunkSize) { i -> ((i * 31 + 17) and 0xFF).toByte() }
                stream.use { s ->
                    for (i in 0 until totalChunks) {
                        val rem = totalBytes - i * chunkSize
                        s.write(if (rem >= chunkSize) chunk else chunk.copyOf(rem))
                        if (sizeKb <= 256 && i == 0) {
                            // Brief yield so early STREAM_REJECTED from meta policy arrives cleanly on small demos.
                            delay(25L)
                        }
                    }
                }
                val elapsedMs = (System.nanoTime() - start) / 1_000_000.0
                val mbPerSec = (totalBytes / (1024.0 * 1024.0)) / (elapsedMs / 1000.0).coerceAtLeast(0.001)
                result = CallResult(
                    ok = true,
                    verb = "openStream()",
                    badge = "EOF",
                    rttMs = elapsedMs,
                    size = totalBytes,
                    body = String.format(
                        Locale.US,
                        "Streamed %s (%d x 64 KB zero-JSON chunks, %.1f MB/s)\nchannel=\"%s\", mime=\"%s\" -> %s",
                        DemoApp.formatBytes(totalBytes),
                        totalChunks,
                        mbPerSec,
                        streamCh,
                        mime,
                        logPeer,
                    ),
                )
                app.recordLog(
                    LogDirection.OUT_DATA,
                    streamCh,
                    logPeer,
                    String.format(Locale.US, "stream %s (%s) -> %s (%.1f ms)", DemoApp.formatBytes(totalBytes), mime, logPeer, elapsedMs),
                    totalBytes,
                    targets = if (isMany) targets else emptyList(),
                )
            } catch (e: AdbcomException) {
                val badge = if (e.code.wireName == "STREAM_REJECTED") "Rejected" else e.code.wireName
                result = CallResult(false, "openStream()", badge, null, null, "[${e.code.wireName}] ${e.message}")
                app.recordLog(LogDirection.ERROR, streamCh, logPeer, "openStream ${e.code.wireName}: ${e.message}")
            } catch (t: Throwable) {
                result = CallResult(false, "openStream()", "Error", null, null, t.message ?: t.javaClass.simpleName)
                app.recordLog(LogDirection.ERROR, streamCh, logPeer, "openStream failed: ${t.message}")
            } finally {
                busy = false
            }
        }
    }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // 1. SDK method selector strip.
        item {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    SdkMethod.entries.forEachIndexed { idx, m ->
                        Chip(
                            label = m.label,
                            selected = idx == methodIdx,
                            mono = true,
                            onClick = { methodIdx = idx },
                        )
                    }
                }
                Text(text = method.summary, style = AdbComType.desc, color = c.text3)
            }
        }

        // 2. Live synced SDK code snippet card (Kotlin / Java).
        item {
            AppCard {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    LcIcon(Icons.Code, tint = c.text2, size = 16.dp)
                    Spacer(Modifier.width(8.dp))
                    Text("SDK code", style = AdbComType.heading, color = c.text1)
                    Spacer(Modifier.weight(1f))
                    Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        Chip(
                            label = "Kotlin",
                            selected = codeLangIdx == 0,
                            small = true,
                            onClick = { codeLangIdx = 0 },
                        )
                        Chip(
                            label = "Java",
                            selected = codeLangIdx == 1,
                            small = true,
                            onClick = { codeLangIdx = 1 },
                        )
                    }
                    Spacer(Modifier.width(4.dp))
                    IconAction(
                        icon = Icons.Copy,
                        contentDescription = "Copy code",
                        onClick = {
                            clipboard.setText(AnnotatedString(snippet))
                            onNotify("Code copied")
                        },
                    )
                }
                Spacer(Modifier.height(10.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(c.surface2)
                        .border(1.dp, c.borderSubtle, RoundedCornerShape(10.dp))
                        .horizontalScroll(rememberScrollState())
                        .padding(12.dp),
                ) {
                    Text(
                        text = highlightMobileCode(snippet, c),
                        style = AdbComType.monoSm.copy(lineHeight = AdbComType.mono.lineHeight),
                        softWrap = false,
                    )
                }
            }
        }

        // 3. Interactive execution card tailored to the active SDK method.
        item {
            AppCard {
                CardHeader(title = method.title, subtitle = "Edits below update the code snippet above in real time.")
                Spacer(Modifier.height(14.dp))

                when (method) {
                    SdkMethod.REQUEST, SdkMethod.REQUEST_ASYNC, SdkMethod.SEND, SdkMethod.POST, SdkMethod.OPEN_STREAM -> {
                        val allowsBroadcast = method == SdkMethod.SEND || method == SdkMethod.POST || method == SdkMethod.OPEN_STREAM
                        FieldLabel(
                            text = if (allowsBroadcast) "Recipients" else "Target",
                            trailing = if (allowsBroadcast) {
                                {
                                    val hint = when {
                                        effectiveMultiTargets == listOf(Target.ALL) -> "All peers"
                                        effectiveMultiTargets.size > 1 -> "${effectiveMultiTargets.size} selected"
                                        else -> "Tap to multi-select"
                                    }
                                    Text(hint, style = AdbComType.monoXs, color = c.text3)
                                }
                            } else {
                                null
                            },
                        )
                        Spacer(Modifier.height(8.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Chip(
                                label = "PC",
                                icon = Icons.Monitor,
                                selected = if (allowsBroadcast) Target.PC in effectiveMultiTargets else selectedTarget == Target.PC,
                                onClick = {
                                    if (allowsBroadcast) toggleMultiTarget(Target.PC) else onTargetSelected(Target.PC)
                                },
                            )
                            Chip(
                                label = "All peers",
                                icon = Icons.Radio,
                                selected = if (allowsBroadcast) effectiveMultiTargets == listOf(Target.ALL) else isBroadcast,
                                onClick = {
                                    if (allowsBroadcast) toggleMultiTarget(Target.ALL) else onTargetSelected(Target.ALL)
                                },
                            )
                            otherPeers.forEach { p ->
                                Chip(
                                    label = p.appName.ifBlank { p.peerId },
                                    icon = Icons.Smartphone,
                                    selected = if (allowsBroadcast) p.peerId in effectiveMultiTargets else selectedTarget == p.peerId,
                                    onClick = {
                                        if (allowsBroadcast) toggleMultiTarget(p.peerId) else onTargetSelected(p.peerId)
                                    },
                                )
                            }
                        }
                        Spacer(Modifier.height(14.dp))

                        FieldLabel("Channel")
                        Spacer(Modifier.height(8.dp))
                        InputField(value = channel, onValueChange = { channel = it }, placeholder = "channel")
                        Spacer(Modifier.height(8.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            CHANNEL_PRESETS.forEach { preset ->
                                Chip(
                                    label = preset,
                                    selected = channel == preset,
                                    mono = true,
                                    small = true,
                                    onClick = {
                                        channel = preset
                                        payload = when (preset) {
                                            "device_info" -> ""
                                            "network" -> JSONObject().apply {
                                                put("method", "GET")
                                                put("url", "/api/v1/demo")
                                                put("status", 200)
                                                put("duration_ms", 42)
                                            }.toString()
                                            else -> payload.ifBlank { "hello from ${BuildConfig.DEMO_NAME}" }
                                        }
                                    },
                                )
                            }
                        }
                        Spacer(Modifier.height(14.dp))

                        if (method == SdkMethod.OPEN_STREAM) {
                            FieldLabel("Meta (mime)", trailing = { Text("sent once on OPEN", style = AdbComType.monoXs, color = c.text3) })
                            Spacer(Modifier.height(8.dp))
                            Row(
                                modifier = Modifier.horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                STREAM_MIMES.forEach { m ->
                                    Chip(
                                        label = m,
                                        selected = streamMime == m,
                                        mono = true,
                                        small = true,
                                        onClick = { streamMime = m },
                                    )
                                }
                            }
                            Spacer(Modifier.height(14.dp))

                            FieldLabel("Stream size", trailing = { Text("64 KB chunks", style = AdbComType.monoXs, color = c.text3) })
                            Spacer(Modifier.height(8.dp))
                            Row(
                                modifier = Modifier.horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                STREAM_SIZES_KB.forEach { kb ->
                                    val label = if (kb >= 1024) "${kb / 1024} MB" else "$kb KB"
                                    Chip(
                                        label = label,
                                        selected = streamSizeKb == kb,
                                        mono = true,
                                        small = true,
                                        onClick = { streamSizeKb = kb },
                                    )
                                }
                            }
                            Spacer(Modifier.height(14.dp))
                        } else {
                            FieldLabel("Payload", trailing = { Text("UTF-8", style = AdbComType.monoXs, color = c.text3) })
                            Spacer(Modifier.height(8.dp))
                            InputField(
                                value = payload,
                                onValueChange = { payload = it },
                                placeholder = "Payload",
                                singleLine = false,
                                minLines = 2,
                            )
                            Spacer(Modifier.height(14.dp))
                        }

                        val blocked = isBroadcast && !allowsBroadcast
                        val ctaText = if (method == SdkMethod.OPEN_STREAM) {
                            val sz = if (streamSizeKb >= 1024) "${streamSizeKb / 1024} MB" else "$streamSizeKb KB"
                            "Run openStream() ($sz)"
                        } else {
                            method.cta
                        }
                        PrimaryButton(
                            text = ctaText,
                            mono = true,
                            icon = if (allowsBroadcast) Icons.Send else Icons.ArrowLeftRight,
                            enabled = !busy && !blocked,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                when (method) {
                                    SdkMethod.REQUEST -> doRequest()
                                    SdkMethod.REQUEST_ASYNC -> doRequestAsync()
                                    SdkMethod.SEND -> doSend()
                                    SdkMethod.POST -> doPost()
                                    SdkMethod.OPEN_STREAM -> doOpenStream()
                                    else -> Unit
                                }
                            },
                        )
                        if (blocked) {
                            Spacer(Modifier.height(10.dp))
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                LcIcon(Icons.Alert, tint = c.warning, size = 14.dp)
                                Spacer(Modifier.width(6.dp))
                                Text(
                                    text = "Broadcast delivers one-way data only: switch to send() or post().",
                                    style = AdbComType.caption,
                                    color = c.warning,
                                )
                            }
                        }
                    }

                    SdkMethod.ON_STREAM -> {
                        FieldLabel(
                            text = "Meta filter policy",
                            trailing = { Text("channel: stream_demo", style = AdbComType.monoXs, color = c.text3) },
                        )
                        Spacer(Modifier.height(8.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            StreamPolicy.entries.forEach { policy ->
                                Chip(
                                    label = policy.label,
                                    selected = streamPolicy == policy,
                                    small = true,
                                    onClick = {
                                        app.setStreamPolicy(policy)
                                        onNotify("Policy: ${policy.label}")
                                    },
                                )
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.surface2)
                                .border(1.dp, c.borderSubtle, RoundedCornerShape(10.dp))
                                .padding(12.dp),
                        ) {
                            if (recentStreams.isEmpty()) {
                                Text(
                                    text = "No incoming streams yet. Push a stream from Web Debugger or another app on channel \"stream_demo\".",
                                    style = AdbComType.bodySm,
                                    color = c.text3,
                                )
                            } else {
                                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    recentStreams.take(5).forEach { s ->
                                        val label = s.filename.ifBlank { s.mime }
                                        val crcPart = if (s.crc32.isNotEmpty()) ", crc=${s.crc32}" else ""
                                        val info = if (s.ok) {
                                            "[${s.timestamp.substring(0, 8)}] #${s.streamId} $label (${DemoApp.formatBytes(s.bytes)}, ${s.chunks} ch$crcPart) -> ${s.status}"
                                        } else {
                                            "[${s.timestamp.substring(0, 8)}] #${s.streamId} $label -> ${s.status}"
                                        }
                                        Text(
                                            text = info,
                                            style = AdbComType.monoXs,
                                            color = if (s.ok) c.text1 else c.danger,
                                            maxLines = 2,
                                        )
                                    }
                                }
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        val peerTarget = otherPeers.firstOrNull()
                        PrimaryButton(
                            text = if (peerTarget != null) "Test video/mp4 stream -> ${peerTarget.appName}" else "Test video/mp4 stream -> PC",
                            icon = Icons.Send,
                            enabled = !busy,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                doOpenStream(
                                    targets = listOf(peerTarget?.peerId ?: Target.PC),
                                    mime = "video/mp4",
                                    sizeKb = 256,
                                )
                            },
                        )
                    }

                    SdkMethod.ON_REQUEST -> {
                        SwitchRow(
                            title = "toggle_test",
                            monoTitle = true,
                            description = if (toggleHandlerEnabled) {
                                "Handler active via onRequest(). Turn off to call Subscription.cancel()."
                            } else {
                                "Subscription cancelled. Incoming calls on toggle_test return NO_HANDLER."
                            },
                            checked = toggleHandlerEnabled,
                            onCheckedChange = { enabled ->
                                app.setToggleHandlerEnabled(enabled)
                                onNotify(if (enabled) "Handler registered" else "Subscription cancelled")
                            },
                        )
                        Spacer(Modifier.height(14.dp))
                        val peerTarget = otherPeers.firstOrNull()
                        PrimaryButton(
                            text = if (peerTarget != null) "Call toggle_test on ${peerTarget.appName}" else "Call toggle_test on PC",
                            icon = Icons.ArrowLeftRight,
                            enabled = !busy,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                doRequest(
                                    target = peerTarget?.peerId ?: Target.PC,
                                    targetCh = "toggle_test",
                                    body = "ping-from-${BuildConfig.DEMO_LABEL}",
                                )
                            },
                        )
                    }

                    SdkMethod.ON_MESSAGE -> {
                        FieldLabel("Channel filter")
                        Spacer(Modifier.height(8.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            SUB_CHANNELS.forEach { f ->
                                Chip(
                                    label = if (f.isEmpty()) "* (all)" else f,
                                    selected = subFilter == f,
                                    mono = true,
                                    small = true,
                                    onClick = { subFilter = f },
                                )
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        val incoming = logs.filter {
                            it.direction == LogDirection.IN_DATA && (subFilter.isEmpty() || it.channel == subFilter)
                        }.take(5)
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.surface2)
                                .border(1.dp, c.borderSubtle, RoundedCornerShape(10.dp))
                                .padding(12.dp),
                        ) {
                            if (incoming.isEmpty()) {
                                Text(
                                    text = "No incoming DATA frames yet. Send a message from PC Debugger or another app.",
                                    style = AdbComType.bodySm,
                                    color = c.text3,
                                )
                            } else {
                                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    incoming.forEach { e ->
                                        Text(
                                            text = "[${e.timestamp.substring(0, 8)}] ${e.channel}: ${e.summary}",
                                            style = AdbComType.monoXs,
                                            color = c.text1,
                                            maxLines = 2,
                                        )
                                    }
                                }
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        PrimaryButton(
                            text = "Broadcast sample notice",
                            icon = Icons.Radio,
                            enabled = !busy,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                doSend(
                                    targets = listOf(Target.ALL),
                                    targetCh = subFilter.ifEmpty { "notice" },
                                    body = "hello peers from ${BuildConfig.DEMO_NAME}",
                                )
                            },
                        )
                    }
                }
            }
        }

        // 4. Live execution result card.
        item {
            AppCard {
                val r = result
                CardHeader(
                    title = "Live result",
                    trailing = {
                        if (r != null) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                if (r.rttMs != null) {
                                    Text(
                                        text = String.format(Locale.US, "%.1f ms", r.rttMs),
                                        style = AdbComType.monoSm,
                                        color = c.text1,
                                    )
                                }
                                if (r.size != null) {
                                    Text(DemoApp.formatBytes(r.size), style = AdbComType.monoSm, color = c.text3)
                                }
                                Tag(r.badge, if (r.ok) Tone.Success else Tone.Danger)
                            }
                        }
                    },
                )
                Spacer(Modifier.height(10.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(c.surface2)
                        .border(1.dp, c.borderSubtle, RoundedCornerShape(10.dp))
                        .padding(12.dp),
                ) {
                    if (r == null) {
                        Text("Run the snippet above to inspect its live result.", style = AdbComType.bodySm, color = c.text3)
                    } else {
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(r.verb, style = AdbComType.monoXs, color = c.text3)
                            Text(
                                text = r.body,
                                style = AdbComType.monoSm.copy(lineHeight = AdbComType.mono.lineHeight),
                                color = if (r.ok) c.text1 else c.danger,
                            )
                        }
                    }
                }
            }
        }
    }
}

private fun escapeQuotes(s: String): String =
    s.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", "\\n")

private fun targetExpr(target: String): String = when (target) {
    Target.PC -> "Target.PC"
    Target.ALL -> "Target.ALL"
    else -> "\"${escapeQuotes(target)}\""
}

private fun targetComment(target: String, peerNames: Map<String, String>): String {
    if (target == Target.PC || target == Target.ALL) return ""
    val raw = peerNames[target]?.trim().orEmpty()
    val short = raw.removePrefix("AdbCom ").removePrefix("Adbcom ").ifBlank { raw }
    return if (short.isNotEmpty()) " // $short" else ""
}

private fun buildTargetBinding(
    targets: List<String>,
    peerNames: Map<String, String>,
    java: Boolean,
): Pair<String, String> {
    if (targets.size <= 1) {
        val single = targets.firstOrNull() ?: Target.PC
        if (single == Target.PC || single == Target.ALL) {
            return "" to targetExpr(single)
        }
        val comment = targetComment(single, peerNames)
        val decl = if (java) {
            "String peerId = ${targetExpr(single)};$comment\n\n"
        } else {
            "val peerId = ${targetExpr(single)}$comment\n\n"
        }
        return decl to "peerId"
    }

    val decl = if (java) {
        val items = targets.mapIndexed { idx, id ->
            val comma = if (idx < targets.lastIndex) "," else ""
            "  ${targetExpr(id)}$comma${targetComment(id, peerNames)}"
        }.joinToString("\n")
        "List<String> targets = Arrays.asList(\n$items\n);\n\n"
    } else {
        val items = targets.joinToString("\n") { id ->
            "  ${targetExpr(id)},${targetComment(id, peerNames)}"
        }
        "val targets = listOf(\n$items\n)\n\n"
    }
    return decl to "targets"
}

private fun buildAndroidSnippet(
    method: SdkMethod,
    java: Boolean,
    targets: List<String>,
    peerNames: Map<String, String>,
    channel: String,
    payload: String,
    subFilter: String,
    streamMime: String,
    streamSizeKb: Int,
    streamPolicy: StreamPolicy,
): String {
    val ch = escapeQuotes(channel)
    val text = escapeQuotes(payload.take(48))
    val (decl, dst) = buildTargetBinding(targets, peerNames, java)
    val subCh = escapeQuotes(subFilter.ifEmpty { "network" })
    val streamCh = if (ch == "echo") "stream_demo" else ch
    val sizeExpr = if (streamSizeKb >= 1024) "${streamSizeKb / 1024} * 1024 * 1024" else "$streamSizeKb * 1024"

    if (java) {
        return when (method) {
            SdkMethod.REQUEST, SdkMethod.REQUEST_ASYNC ->
                "${decl}Adbcom.channel(\"$ch\").requestAsync(\n" +
                    "    \"$text\", $dst, 5000L,\n" +
                    "    reply -> Log.d(\"AdbCom\", reply.getText()),\n" +
                    "    err -> Log.e(\"AdbCom\", err.getMessage())\n" +
                    ");"
            SdkMethod.SEND ->
                "// Suspending API is Kotlin-first; use post() from Java:\n" +
                    "${decl}boolean ok = Adbcom.channel(\"$ch\")\n  .post(\"$text\", $dst);"
            SdkMethod.POST ->
                "${decl}boolean queued = Adbcom.channel(\"$ch\")\n  .post(\"$text\", $dst);"
            SdkMethod.OPEN_STREAM ->
                "// Stream API uses Kotlin coroutines (openStream / write / close):\n" +
                    "${decl}// Map<String, String> meta = Map.of(\"mime\", \"$streamMime\");\n" +
                    "// Adbcom.channel(\"$streamCh\").openStream($dst, meta)"
            SdkMethod.ON_STREAM ->
                "// Register an incoming stream handler (Kotlin coroutines):\n" +
                    "// Adbcom.channel(\"stream_demo\").onStream { stream ->\n" +
                    "//   if (stream.meta[\"mime\"] == \"video/mp4\") stream.reject(\"blocked\")\n" +
                    "// }"
            SdkMethod.ON_REQUEST ->
                "Subscription sub = Adbcom.channel(\"toggle_test\")\n" +
                    "    .onRequest((req, cont) -> Payload.of(\"ok:\" + req.getText()));\n" +
                    "// sub.cancel();"
            SdkMethod.ON_MESSAGE ->
                if (subFilter.isEmpty()) {
                    "Subscription sub = Adbcom.onAnyMessage(msg -> {\n" +
                        "    Log.d(\"AdbCom\", msg.getChannel() + \": \" + msg.getText());\n" +
                        "});"
                } else {
                    "Subscription sub = Adbcom.channel(\"$subCh\").onMessage(msg -> {\n" +
                        "    Log.d(\"AdbCom\", msg.getSrc() + \": \" + msg.getText());\n" +
                        "});"
                }
        }
    }

    return when (method) {
        SdkMethod.REQUEST ->
            "${decl}val reply = Adbcom.channel(\"$ch\")\n  .request(\"$text\", to = $dst)\nprintln(reply.text)"
        SdkMethod.REQUEST_ASYNC ->
            "${decl}Adbcom.channel(\"$ch\").requestAsync(\n" +
                "  text = \"$text\", to = $dst,\n" +
                "  onSuccess = { reply -> println(reply.text) },\n" +
                "  onError = { err -> println(err.message) },\n" +
                ")"
        SdkMethod.SEND ->
            "${decl}Adbcom.channel(\"$ch\")\n  .send(\"$text\", to = $dst)"
        SdkMethod.POST ->
            "${decl}val queued = Adbcom.channel(\"$ch\")\n  .post(\"$text\", to = $dst)"
        SdkMethod.OPEN_STREAM ->
            "${decl}val meta = mapOf(\"mime\" to \"$streamMime\")\n" +
                "Adbcom.channel(\"$streamCh\")\n" +
                "  .openStream($dst, meta).use { s ->\n" +
                "    s.write(ByteArray($sizeExpr))\n" +
                "  }"
        SdkMethod.ON_STREAM -> {
            val guard = when (streamPolicy) {
                StreamPolicy.ACCEPT_ALL -> ""
                StreamPolicy.REJECT_VIDEO ->
                    "  if (s.meta[\"mime\"] == \"video/mp4\") {\n" +
                        "    s.reject(\"video/mp4 rejected\")\n" +
                        "    return@onStream\n" +
                        "  }\n"
                StreamPolicy.PNG_ONLY ->
                    "  if (s.meta[\"mime\"] != \"image/png\") {\n" +
                        "    s.reject(\"only image/png accepted\")\n" +
                        "    return@onStream\n" +
                        "  }\n"
            }
            "Adbcom.channel(\"stream_demo\").onStream { s ->\n" +
                guard +
                "  s.chunks.collect { consume(it.bytes) }\n" +
                "}"
        }
        SdkMethod.ON_REQUEST ->
            "val sub = Adbcom.channel(\"toggle_test\").onRequest { req ->\n" +
                "    Payload.of(\"ok:\${req.text}\")\n" +
                "}\n" +
                "// sub.cancel() to unregister"
        SdkMethod.ON_MESSAGE ->
            if (subFilter.isEmpty()) {
                "val sub = Adbcom.onAnyMessage { msg ->\n" +
                    "    println(\"\${msg.channel}: \${msg.text}\")\n" +
                    "}"
            } else {
                "val sub = Adbcom.channel(\"$subCh\").onMessage { msg ->\n" +
                    "    println(\"\${msg.src}: \${msg.text}\")\n" +
                    "}"
            }
    }
}

private val CODE_TOKEN_REGEX = Regex(
    "(//[^\\n]*)|(\"(?:\\\\.|[^\"\\\\])*\")|\\b(val|var|fun|suspend|boolean|return|true|false|null)\\b|\\b(\\d+(?:_\\d+)*L?)\\b",
)

private fun highlightMobileCode(code: String, c: AdbComColors): AnnotatedString = buildAnnotatedString {
    append(code)
    addStyle(SpanStyle(color = c.text1), 0, code.length)
    CODE_TOKEN_REGEX.findAll(code).forEach { m ->
        val style = when {
            m.groups[1] != null -> SpanStyle(color = c.text3, fontStyle = FontStyle.Italic)
            m.groups[2] != null -> SpanStyle(color = c.success)
            m.groups[3] != null -> SpanStyle(color = c.accentText, fontWeight = FontWeight.Medium)
            m.groups[4] != null -> SpanStyle(color = c.warning)
            else -> null
        }
        if (style != null) addStyle(style, m.range.first, m.range.last + 1)
    }
}

private fun prettyOrRaw(raw: String): String {
    val t = raw.trim()
    if (t.startsWith("{") && t.endsWith("}")) {
        return runCatching { JSONObject(t).toString(2) }.getOrDefault(raw)
    }
    return raw
}
