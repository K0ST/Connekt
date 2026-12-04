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
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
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

private val CHANNEL_PRESETS = listOf("echo", "device_info", "log", "network", "toggle_test")

private data class CallResult(val ok: Boolean, val verb: String, val rttMs: Double?, val size: Int?, val body: String)

@Composable
fun PlaygroundTab(
    app: DemoApp,
    peers: List<PeerInfo>,
    selectedTarget: String,
    onTargetSelected: (String) -> Unit,
    toggleHandlerEnabled: Boolean,
    onNotify: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val scope = rememberCoroutineScope()
    var channel by rememberSaveable { mutableStateOf("echo") }
    var payload by rememberSaveable { mutableStateOf("hello from ${BuildConfig.DEMO_NAME}") }
    var busy by rememberSaveable { mutableStateOf(false) }
    var result by remember { mutableStateOf<CallResult?>(null) }

    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    val isBroadcast = selectedTarget == Target.ALL
    val ch = channel.trim().ifEmpty { "echo" }

    fun doRequest() {
        scope.launch {
            busy = true
            val start = System.nanoTime()
            try {
                val reply = Adbcom.channel(ch).request(text = payload, to = selectedTarget, timeoutMs = 5_000L)
                val rtt = (System.nanoTime() - start) / 1_000_000.0
                result = CallResult(true, "request()", rtt, reply.size, prettyOrRaw(reply.text))
                app.recordLog(LogDirection.OUT_REQ, ch, selectedTarget, String.format(Locale.US, "request %.1f ms -> %s", rtt, reply.text.take(140)), reply.size)
            } catch (t: Throwable) {
                result = CallResult(false, "request()", null, null, t.message ?: t.javaClass.simpleName)
                app.recordLog(LogDirection.ERROR, ch, selectedTarget, "request failed: ${t.message}")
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
                    result = CallResult(true, "requestAsync()", rtt, reply.size, prettyOrRaw(reply.text))
                    busy = false
                }
                app.recordLog(LogDirection.OUT_REQ, ch, selectedTarget, String.format(Locale.US, "requestAsync %.1f ms -> %s", rtt, reply.text.take(140)), reply.size)
            },
            onError = { err ->
                scope.launch(Dispatchers.Main.immediate) {
                    result = CallResult(false, "requestAsync()", null, null, err.message ?: err.javaClass.simpleName)
                    busy = false
                }
                app.recordLog(LogDirection.ERROR, ch, selectedTarget, "requestAsync failed: ${err.message}")
            },
        )
    }

    fun doSend() {
        scope.launch {
            busy = true
            try {
                Adbcom.channel(ch).send(payload, to = selectedTarget)
                result = CallResult(true, "send()", null, payload.toByteArray().size, "Delivered one DATA frame on \"$ch\".")
                app.recordLog(LogDirection.OUT_DATA, ch, selectedTarget, "send: ${payload.take(120)}", payload.toByteArray().size)
            } catch (t: Throwable) {
                result = CallResult(false, "send()", null, null, t.message ?: t.javaClass.simpleName)
                app.recordLog(LogDirection.ERROR, ch, selectedTarget, "send failed: ${t.message}")
            } finally {
                busy = false
            }
        }
    }

    fun doPost() {
        val ok = Adbcom.channel(ch).post(payload, to = selectedTarget)
        result = CallResult(
            ok, "post()", null, payload.toByteArray().size,
            if (ok) "Queued without waiting (returned true)." else "Dropped: offline or queue full (returned false).",
        )
        app.recordLog(if (ok) LogDirection.OUT_DATA else LogDirection.ERROR, ch, selectedTarget, "post=$ok: ${payload.take(120)}", payload.toByteArray().size)
    }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            AppCard {
                CardHeader(title = "Compose a call", subtitle = "Adbcom.channel(name) against the PC, another app, or every peer.")
                Spacer(Modifier.height(16.dp))

                FieldLabel("Target")
                Spacer(Modifier.height(8.dp))
                Row(
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Chip(label = "PC", icon = Icons.Terminal, selected = selectedTarget == Target.PC, onClick = { onTargetSelected(Target.PC) })
                    Chip(label = "All peers", icon = Icons.Radio, selected = isBroadcast, onClick = { onTargetSelected(Target.ALL) })
                    otherPeers.forEach { p ->
                        Chip(
                            label = p.appName.ifBlank { p.peerId },
                            icon = Icons.Smartphone,
                            selected = selectedTarget == p.peerId,
                            onClick = { onTargetSelected(p.peerId) },
                        )
                    }
                }
                Spacer(Modifier.height(16.dp))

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
                                        put("method", "GET"); put("url", "/api/v1/demo"); put("status", 200); put("duration_ms", 42)
                                    }.toString()
                                    else -> payload.ifBlank { "hello from ${BuildConfig.DEMO_NAME}" }
                                }
                            },
                        )
                    }
                }
                Spacer(Modifier.height(16.dp))

                FieldLabel("Payload", trailing = { Text("UTF-8", style = AdbComType.monoXs, color = c.text3) })
                Spacer(Modifier.height(8.dp))
                InputField(value = payload, onValueChange = { payload = it }, placeholder = "Payload", singleLine = false, minLines = 3)
                Spacer(Modifier.height(16.dp))

                PrimaryButton(
                    text = "request()",
                    mono = true,
                    icon = Icons.Send,
                    enabled = !busy && !isBroadcast,
                    modifier = Modifier.fillMaxWidth(),
                    onClick = { doRequest() },
                )
                Spacer(Modifier.height(8.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    SecondaryButton(text = "requestAsync()", mono = true, enabled = !busy && !isBroadcast, modifier = Modifier.weight(1.4f), onClick = { doRequestAsync() })
                    SecondaryButton(text = "send()", mono = true, enabled = !busy, modifier = Modifier.weight(1f), onClick = { doSend() })
                    SecondaryButton(text = "post()", mono = true, modifier = Modifier.weight(1f), onClick = { doPost() })
                }
                if (isBroadcast) {
                    Spacer(Modifier.height(10.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        LcIcon(Icons.Alert, tint = c.warning, size = 14.dp)
                        Spacer(Modifier.width(6.dp))
                        Text("Broadcast delivers one-way data only: use send() or post().", style = AdbComType.caption, color = c.warning)
                    }
                }
            }
        }

        item {
            AppCard {
                val r = result
                CardHeader(
                    title = "Result",
                    trailing = {
                        if (r != null) {
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                if (r.rttMs != null) {
                                    Text(String.format(Locale.US, "%.1f ms", r.rttMs), style = AdbComType.monoSm, color = c.text1)
                                }
                                if (r.size != null) {
                                    Text(DemoApp.formatBytes(r.size), style = AdbComType.monoSm, color = c.text3)
                                }
                                Tag(if (r.ok) "OK" else "Error", if (r.ok) Tone.Success else Tone.Danger)
                            }
                        }
                    },
                )
                Spacer(Modifier.height(12.dp))
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(c.surface2)
                        .border(1.dp, c.borderSubtle, RoundedCornerShape(10.dp))
                        .padding(12.dp),
                ) {
                    if (r == null) {
                        Text("Run a call to see its response here.", style = AdbComType.bodySm, color = c.text3)
                    } else {
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(r.verb, style = AdbComType.monoXs, color = c.text3)
                            Text(r.body, style = AdbComType.monoSm.copy(lineHeight = AdbComType.mono.lineHeight), color = if (r.ok) c.text1 else c.danger)
                        }
                    }
                }
            }
        }

        item {
            AppCard {
                SwitchRow(
                    title = "toggle_test",
                    monoTitle = true,
                    description = if (toggleHandlerEnabled) {
                        "Handler registered with onRequest(). Turn off to call Subscription.cancel()."
                    } else {
                        "Subscription cancelled. Calls to this channel now return NO_HANDLER."
                    },
                    checked = toggleHandlerEnabled,
                    onCheckedChange = { enabled ->
                        app.setToggleHandlerEnabled(enabled)
                        onNotify(if (enabled) "Handler registered" else "Subscription cancelled")
                    },
                )
            }
        }
    }
}

private fun prettyOrRaw(raw: String): String {
    val t = raw.trim()
    if (t.startsWith("{") && t.endsWith("}")) {
        return runCatching { JSONObject(t).toString(2) }.getOrDefault(raw)
    }
    return raw
}
