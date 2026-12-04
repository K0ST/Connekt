package com.adbcom.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.adbcom.demo.BuildConfig
import com.adbcom.demo.DemoApp
import com.adbcom.demo.LogDirection
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.PeerInfo
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.util.Locale

@Composable
fun PlaygroundTab(
    app: DemoApp,
    peers: List<PeerInfo>,
    selectedTarget: String,
    onTargetSelected: (String) -> Unit,
    toggleHandlerEnabled: Boolean,
    onNotify: (String) -> Unit,
) {
    val p = LocalStudioPalette.current
    val scope = rememberCoroutineScope()
    var channel by rememberSaveable { mutableStateOf("echo") }
    var payloadText by rememberSaveable { mutableStateOf("hello from ${BuildConfig.DEMO_LABEL}") }
    var lastStatus by rememberSaveable { mutableStateOf("Idle") }
    var lastIsError by rememberSaveable { mutableStateOf(false) }
    var lastResponseBody by rememberSaveable { mutableStateOf("") }
    var busy by rememberSaveable { mutableStateOf(false) }

    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    val isBroadcast = selectedTarget == Target.ALL

    LazyColumn(modifier = Modifier.fillMaxSize()) {
        // Destination & channel band.
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 20.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                SectionEyebrow(text = "Target")
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    MinimalChoicePill(
                        label = "pc",
                        selected = selectedTarget == Target.PC,
                        mono = true,
                        onClick = { onTargetSelected(Target.PC) },
                    )
                    MinimalChoicePill(
                        label = "* (all)",
                        selected = selectedTarget == Target.ALL,
                        mono = true,
                        onClick = { onTargetSelected(Target.ALL) },
                    )
                    otherPeers.forEach { peer ->
                        MinimalChoicePill(
                            label = peer.appName.ifBlank { peer.peerId },
                            selected = selectedTarget == peer.peerId,
                            onClick = { onTargetSelected(peer.peerId) },
                        )
                    }
                }

                SectionEyebrow(text = "Channel")
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    listOf("echo", "device_info", "log", "network", "toggle_test").forEach { preset ->
                        MinimalChoicePill(
                            label = preset,
                            selected = channel == preset,
                            mono = true,
                            onClick = {
                                channel = preset
                                when (preset) {
                                    "device_info" -> payloadText = ""
                                    "network" -> payloadText = JSONObject().apply {
                                        put("method", "GET")
                                        put("url", "/api/v1/demo/ping")
                                        put("status", 200)
                                        put("duration_ms", 42)
                                    }.toString()
                                    else -> if (payloadText.isBlank()) {
                                        payloadText = "hello from ${BuildConfig.DEMO_LABEL}"
                                    }
                                }
                            },
                        )
                    }
                }

                MinimalTextInput(
                    value = channel,
                    onValueChange = { channel = it },
                    placeholder = "Channel name",
                    mono = true,
                )

                MinimalTextInput(
                    value = payloadText,
                    onValueChange = { payloadText = it },
                    placeholder = "UTF-8 payload...",
                    mono = true,
                    singleLine = false,
                    minLines = 3,
                )

                // 2x2 architectural verb matrix.
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    StudioButton(
                        label = "request()",
                        primary = true,
                        mono = true,
                        enabled = !busy && !isBroadcast,
                        onClick = {
                            val ch = channel.trim().ifEmpty { "echo" }
                            scope.launch {
                                busy = true
                                val startNs = System.nanoTime()
                                try {
                                    val reply = Adbcom.channel(ch).request(
                                        text = payloadText,
                                        to = selectedTarget,
                                        timeoutMs = 5_000L,
                                    )
                                    val rttMs = (System.nanoTime() - startNs) / 1_000_000.0
                                    lastIsError = false
                                    lastStatus = String.format(
                                        Locale.US,
                                        "OK \u00B7 %.1f ms \u00B7 %s",
                                        rttMs,
                                        DemoApp.formatBytes(reply.size),
                                    )
                                    lastResponseBody = prettyOrRaw(reply.text)
                                    app.recordLog(
                                        direction = LogDirection.OUT_REQ,
                                        channel = ch,
                                        peer = selectedTarget,
                                        summary = String.format(
                                            Locale.US,
                                            "request %.1f ms -> %s",
                                            rttMs,
                                            reply.text.take(140),
                                        ),
                                        sizeBytes = reply.size,
                                    )
                                } catch (t: Throwable) {
                                    lastIsError = true
                                    lastStatus = "ERROR"
                                    lastResponseBody = t.message ?: t.javaClass.simpleName
                                    app.recordLog(
                                        direction = LogDirection.ERROR,
                                        channel = ch,
                                        peer = selectedTarget,
                                        summary = "request error: ${t.message}",
                                    )
                                } finally {
                                    busy = false
                                }
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )

                    StudioButton(
                        label = "requestAsync()",
                        mono = true,
                        enabled = !busy && !isBroadcast,
                        onClick = {
                            val ch = channel.trim().ifEmpty { "echo" }
                            busy = true
                            val startNs = System.nanoTime()
                            Adbcom.channel(ch).requestAsync(
                                text = payloadText,
                                to = selectedTarget,
                                timeoutMs = 5_000L,
                                onSuccess = { reply ->
                                    val rttMs = (System.nanoTime() - startNs) / 1_000_000.0
                                    scope.launch(Dispatchers.Main.immediate) {
                                        lastIsError = false
                                        lastStatus = String.format(
                                            Locale.US,
                                            "ASYNC OK \u00B7 %.1f ms \u00B7 %s",
                                            rttMs,
                                            DemoApp.formatBytes(reply.size),
                                        )
                                        lastResponseBody = prettyOrRaw(reply.text)
                                        busy = false
                                    }
                                    app.recordLog(
                                        direction = LogDirection.OUT_REQ,
                                        channel = ch,
                                        peer = selectedTarget,
                                        summary = String.format(
                                            Locale.US,
                                            "requestAsync %.1f ms -> %s",
                                            rttMs,
                                            reply.text.take(140),
                                        ),
                                        sizeBytes = reply.size,
                                    )
                                },
                                onError = { err ->
                                    scope.launch(Dispatchers.Main.immediate) {
                                        lastIsError = true
                                        lastStatus = "ASYNC ERROR"
                                        lastResponseBody = err.message ?: err.javaClass.simpleName
                                        busy = false
                                    }
                                    app.recordLog(
                                        direction = LogDirection.ERROR,
                                        channel = ch,
                                        peer = selectedTarget,
                                        summary = "requestAsync error: ${err.message}",
                                    )
                                },
                            )
                        },
                        modifier = Modifier.weight(1f),
                    )
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    StudioButton(
                        label = "send()",
                        mono = true,
                        enabled = !busy,
                        onClick = {
                            val ch = channel.trim().ifEmpty { "log" }
                            scope.launch {
                                busy = true
                                try {
                                    Adbcom.channel(ch).send(payloadText, to = selectedTarget)
                                    lastIsError = false
                                    lastStatus = "SENT -> $selectedTarget"
                                    lastResponseBody = "Delivered DATA frame on [$ch]"
                                    app.recordLog(
                                        direction = LogDirection.OUT_DATA,
                                        channel = ch,
                                        peer = selectedTarget,
                                        summary = "send OK: ${payloadText.take(120)}",
                                        sizeBytes = payloadText.toByteArray().size,
                                    )
                                } catch (t: Throwable) {
                                    lastIsError = true
                                    lastStatus = "SEND ERROR"
                                    lastResponseBody = t.message ?: t.javaClass.simpleName
                                    app.recordLog(
                                        direction = LogDirection.ERROR,
                                        channel = ch,
                                        peer = selectedTarget,
                                        summary = "send error: ${t.message}",
                                    )
                                } finally {
                                    busy = false
                                }
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )

                    StudioButton(
                        label = "post()",
                        mono = true,
                        onClick = {
                            val ch = channel.trim().ifEmpty { "log" }
                            val ok = Adbcom.channel(ch).post(payloadText, to = selectedTarget)
                            lastIsError = !ok
                            lastStatus = if (ok) "POST -> true" else "POST -> false (dropped)"
                            lastResponseBody = "Non-blocking DATA on [$ch] -> $selectedTarget"
                            app.recordLog(
                                direction = if (ok) LogDirection.OUT_DATA else LogDirection.ERROR,
                                channel = ch,
                                peer = selectedTarget,
                                summary = "post=$ok: ${payloadText.take(120)}",
                                sizeBytes = payloadText.toByteArray().size,
                            )
                        },
                        modifier = Modifier.weight(1f),
                    )
                }

                if (isBroadcast) {
                    Text(
                        text = "Broadcast (*) supports post() and send() only.",
                        fontFamily = JetBrainsMonoFamily,
                        fontSize = 11.sp,
                        color = p.warn,
                    )
                }
            }
            HairlineDivider()
        }

        // Response band.
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 18.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                SectionEyebrow(
                    text = "Response",
                    trailing = {
                        Text(
                            text = lastStatus,
                            fontFamily = JetBrainsMonoFamily,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            color = when {
                                lastIsError -> p.err
                                lastStatus == "Idle" -> p.textMuted
                                else -> p.ok
                            },
                        )
                    },
                )

                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(7.dp))
                        .background(p.surfaceSubtle)
                        .border(0.75.dp, p.border, RoundedCornerShape(7.dp))
                        .padding(12.dp),
                ) {
                    Text(
                        text = lastResponseBody.ifEmpty { "No output yet." },
                        fontFamily = JetBrainsMonoFamily,
                        fontSize = 12.sp,
                        lineHeight = 18.sp,
                        color = if (lastResponseBody.isEmpty()) p.textMuted else p.textPrimary,
                    )
                }
            }
            HairlineDivider()
        }

        // Dynamic Subscription.cancel() toggle band.
        item {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = "toggle_test handler",
                        fontFamily = JetBrainsMonoFamily,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        color = p.textPrimary,
                    )
                    Text(
                        text = if (toggleHandlerEnabled) {
                            "Active \u00B7 disable to call Subscription.cancel()"
                        } else {
                            "Cancelled \u00B7 incoming calls return NO_HANDLER"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = p.textMuted,
                    )
                }
                Spacer(Modifier.width(12.dp))
                Switch(
                    checked = toggleHandlerEnabled,
                    onCheckedChange = { enabled ->
                        app.setToggleHandlerEnabled(enabled)
                        onNotify(if (enabled) "Handler registered" else "Subscription cancelled")
                    },
                    colors = SwitchDefaults.colors(
                        checkedThumbColor = p.accentOnFill,
                        checkedTrackColor = p.accentFill,
                        uncheckedThumbColor = p.textSecondary,
                        uncheckedTrackColor = p.surfaceSubtle,
                        uncheckedBorderColor = p.borderStrong,
                    ),
                )
            }
        }

        item { Spacer(Modifier.height(24.dp)) }
    }
}

private fun prettyOrRaw(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
        return runCatching { JSONObject(trimmed).toString(2) }.getOrDefault(raw)
    }
    return raw
}
