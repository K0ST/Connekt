package com.adbcom.demo.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Done
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Send
import androidx.compose.material3.Button
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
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

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun PlaygroundTab(
    app: DemoApp,
    peers: List<PeerInfo>,
    selectedTarget: String,
    onTargetSelected: (String) -> Unit,
    toggleHandlerEnabled: Boolean,
    onNotify: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var channel by rememberSaveable { mutableStateOf("echo") }
    var payloadText by rememberSaveable { mutableStateOf("hello from ${BuildConfig.DEMO_LABEL}") }
    var lastStatus by rememberSaveable { mutableStateOf("Ready - pick an API verb below") }
    var lastIsError by rememberSaveable { mutableStateOf(false) }
    var lastResponseBody by rememberSaveable { mutableStateOf("") }
    var busy by rememberSaveable { mutableStateOf(false) }

    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    val isBroadcast = selectedTarget == Target.ALL

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // Target & channel composer card.
        item {
            OutlinedCard(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    CardSectionTitle(
                        title = "Channel API Playground",
                        subtitle = "Exercise Adbcom.channel(name) across PC Hub, peer-to-peer relay, and broadcast",
                    )

                    Text(
                        text = "TARGET",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        FilterChip(
                            selected = selectedTarget == Target.PC,
                            onClick = { onTargetSelected(Target.PC) },
                            label = { Text("Target.PC (pc)") },
                        )
                        FilterChip(
                            selected = selectedTarget == Target.ALL,
                            onClick = { onTargetSelected(Target.ALL) },
                            label = { Text("Target.ALL (*)") },
                        )
                        otherPeers.forEach { p ->
                            FilterChip(
                                selected = selectedTarget == p.peerId,
                                onClick = { onTargetSelected(p.peerId) },
                                label = { Text(p.appName.ifBlank { p.peerId }) },
                            )
                        }
                    }

                    Text(
                        text = "CHANNEL PRESETS",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        listOf("echo", "device_info", "log", "network", "toggle_test").forEach { preset ->
                            FilterChip(
                                selected = channel == preset,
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
                                label = { Text(preset, fontFamily = FontFamily.Monospace) },
                            )
                        }
                    }

                    OutlinedTextField(
                        value = channel,
                        onValueChange = { channel = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("Channel name") },
                        singleLine = true,
                    )

                    OutlinedTextField(
                        value = payloadText,
                        onValueChange = { payloadText = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("UTF-8 Payload") },
                        minLines = 2,
                        maxLines = 5,
                    )

                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)

                    // 4 SDK outbound verbs in a clean 2x2 grid.
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        OutlinedButton(
                            onClick = {
                                val ch = channel.trim().ifEmpty { "log" }
                                val ok = Adbcom.channel(ch).post(payloadText, to = selectedTarget)
                                lastIsError = !ok
                                lastStatus = if (ok) {
                                    "post() -> true (queued to $selectedTarget)"
                                } else {
                                    "post() -> false (dropped: offline or queue full)"
                                }
                                lastResponseBody = "Fire-and-forget DATA frame on [$ch]"
                                app.recordLog(
                                    direction = if (ok) LogDirection.OUT_DATA else LogDirection.ERROR,
                                    channel = ch,
                                    peer = selectedTarget,
                                    summary = "post()=$ok: ${payloadText.take(120)}",
                                    sizeBytes = payloadText.toByteArray().size,
                                )
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(Icons.Rounded.PlayArrow, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(4.dp))
                            Text("post()")
                        }

                        FilledTonalButton(
                            enabled = !busy,
                            onClick = {
                                val ch = channel.trim().ifEmpty { "log" }
                                scope.launch {
                                    busy = true
                                    try {
                                        Adbcom.channel(ch).send(payloadText, to = selectedTarget)
                                        lastIsError = false
                                        lastStatus = "send() -> OK (delivered to $selectedTarget)"
                                        lastResponseBody = "Suspending reliable DATA frame sent on [$ch]"
                                        app.recordLog(
                                            direction = LogDirection.OUT_DATA,
                                            channel = ch,
                                            peer = selectedTarget,
                                            summary = "send() OK: ${payloadText.take(120)}",
                                            sizeBytes = payloadText.toByteArray().size,
                                        )
                                    } catch (t: Throwable) {
                                        lastIsError = true
                                        lastStatus = "send() failed"
                                        lastResponseBody = t.message ?: t.javaClass.simpleName
                                        app.recordLog(
                                            direction = LogDirection.ERROR,
                                            channel = ch,
                                            peer = selectedTarget,
                                            summary = "send() error: ${t.message}",
                                        )
                                    } finally {
                                        busy = false
                                    }
                                }
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(Icons.Rounded.Send, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(4.dp))
                            Text("send()")
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Button(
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
                                            "request() -> OK in %.1f ms (%s)",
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
                                                "request() %.1f ms -> %s",
                                                rttMs,
                                                reply.text.take(140),
                                            ),
                                            sizeBytes = reply.size,
                                        )
                                    } catch (t: Throwable) {
                                        lastIsError = true
                                        lastStatus = "request() failed"
                                        lastResponseBody = t.message ?: t.javaClass.simpleName
                                        app.recordLog(
                                            direction = LogDirection.ERROR,
                                            channel = ch,
                                            peer = selectedTarget,
                                            summary = "request() error: ${t.message}",
                                        )
                                    } finally {
                                        busy = false
                                    }
                                }
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(Icons.Rounded.Refresh, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(4.dp))
                            Text("request()")
                        }

                        FilledTonalButton(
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
                                                "requestAsync() -> OK in %.1f ms (%s)",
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
                                                "requestAsync() %.1f ms -> %s",
                                                rttMs,
                                                reply.text.take(140),
                                            ),
                                            sizeBytes = reply.size,
                                        )
                                    },
                                    onError = { err ->
                                        scope.launch(Dispatchers.Main.immediate) {
                                            lastIsError = true
                                            lastStatus = "requestAsync() failed"
                                            lastResponseBody = err.message ?: err.javaClass.simpleName
                                            busy = false
                                        }
                                        app.recordLog(
                                            direction = LogDirection.ERROR,
                                            channel = ch,
                                            peer = selectedTarget,
                                            summary = "requestAsync() error: ${err.message}",
                                        )
                                    },
                                )
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(Icons.Rounded.Done, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(4.dp))
                            Text("requestAsync()")
                        }
                    }

                    if (isBroadcast) {
                        Text(
                            text = "Broadcast Target.ALL (*) supports unidirectional post() and send() only.",
                            style = MaterialTheme.typography.bodySmall,
                            color = SemanticColors.Amber,
                        )
                    }
                }
            }
        }

        // Response console card.
        item {
            OutlinedCard(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = "Last Result",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                        )
                        StatusPill(
                            label = if (lastIsError) "ERROR" else "RESULT",
                            color = if (lastIsError) SemanticColors.Rose else SemanticColors.Emerald,
                        )
                    }
                    Text(
                        text = lastStatus,
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        color = if (lastIsError) SemanticColors.Rose else MaterialTheme.colorScheme.primary,
                    )
                    if (lastResponseBody.isNotEmpty()) {
                        Surface(
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(10.dp),
                            color = MaterialTheme.colorScheme.surfaceVariant,
                        ) {
                            Text(
                                text = lastResponseBody,
                                modifier = Modifier.padding(12.dp),
                                style = MaterialTheme.typography.bodySmall,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }
                }
            }
        }

        // Dynamic Subscription.cancel() showcase card.
        item {
            OutlinedCard(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "Dynamic Subscription (toggle_test)",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = if (toggleHandlerEnabled) {
                                    "onRequest() is active. Turn OFF to call Subscription.cancel()."
                                } else {
                                    "Cancelled! Calling toggle_test from PC now returns NO_HANDLER."
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Spacer(Modifier.width(12.dp))
                        Switch(
                            checked = toggleHandlerEnabled,
                            onCheckedChange = { enabled ->
                                app.setToggleHandlerEnabled(enabled)
                                onNotify(
                                    if (enabled) "toggle_test handler registered" else "toggle_test subscription cancelled",
                                )
                            },
                        )
                    }
                }
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }
}

private fun prettyOrRaw(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
        return runCatching { JSONObject(trimmed).toString(2) }.getOrDefault(raw)
    }
    return raw
}
