package dev.mobra.connekt.demo.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.mobra.connekt.demo.BenchResult
import dev.mobra.connekt.demo.BenchmarkMode
import dev.mobra.connekt.demo.ContinuousBenchStats
import dev.mobra.connekt.demo.DemoApp
import dev.mobra.connekt.demo.InboundBenchState
import dev.mobra.connekt.demo.LiveEventItem
import dev.mobra.connekt.demo.LiveEventRxState
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.PeerInfo
import kotlinx.coroutines.launch
import java.util.Locale

private val SIZES_KB = listOf(256, 1024, 4096)
private val SIZE_TABS = listOf("256 KB", "1 MB", "4 MB")
private const val DOT = " \u00B7 "

@Composable
fun DataStreamTab(
    app: DemoApp,
    myName: String,
    peers: List<PeerInfo>,
    benchTab: Int,
    onSelectBenchTab: (Int) -> Unit,
    benchRunning: Boolean,
    benchHistory: List<BenchResult>,
    continuousBench: ContinuousBenchStats,
    inboundBench: InboundBenchState,
    streamRunning: Boolean,
    streamRateHz: Int,
    streamTarget: String,
    streamSentCount: Long,
    liveEventsOut: List<LiveEventItem>,
    liveEventsRx: LiveEventRxState,
    onNotify: (String) -> Unit,
) {
    val c = ConnektTheme.colors
    val scope = rememberCoroutineScope()
    val otherPeers = peers.filter { it.peerId != Connekt.peerId }

    var target by rememberSaveable { mutableStateOf(Target.PC) }
    var sizeIndex by rememberSaveable { mutableIntStateOf(1) }
    var continuousMode by rememberSaveable { mutableIntStateOf(1) } // 0 = Single, 1 = Continuous
    var dirIndex by rememberSaveable { mutableIntStateOf(0) } // 0 = Upload, 1 = Round-trip

    val effectiveBenchTarget = if (target == Target.PC || otherPeers.any { it.peerId == target }) target else Target.PC
    val effectiveEventTarget = if (
        streamTarget == Target.PC ||
        streamTarget == Target.ALL ||
        otherPeers.any { it.peerId == streamTarget }
    ) {
        streamTarget
    } else {
        Target.PC
    }
    val eventTargetLabel = when (effectiveEventTarget) {
        Target.PC -> "PC Hub"
        Target.ALL -> "All (${otherPeers.size + 1})"
        else -> app.displayNameFor(effectiveEventTarget)
    }

    val mode = BenchmarkMode.entries[dirIndex]
    val latest = benchHistory.firstOrNull()

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // Mutually exclusive top switch (also synced across all devices).
        item {
            Segmented(
                options = listOf("Throughput", "Live Events"),
                selectedIndex = benchTab,
                onSelect = { next ->
                    if (next != benchTab) {
                        if (next == 0) app.stopLiveStream() else app.stopContinuousBenchmark()
                        onSelectBenchTab(next)
                    }
                },
            )
        }

        if (benchTab == 0) {
            if (inboundBench.active && !continuousBench.running) {
                // LIVE RECEIVER MODE: automatically shown when another device starts Throughput toward this phone.
                item {
                    AppCard(contentPadding = PaddingValues(0.dp)) {
                        LinearProgressIndicator(
                            modifier = Modifier.fillMaxWidth().height(2.dp),
                            color = c.accent,
                            trackColor = c.borderSubtle,
                        )
                        Column(
                            modifier = Modifier.padding(16.dp),
                            verticalArrangement = Arrangement.spacedBy(14.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                StatusDot(color = c.accent, size = 8.dp, pulse = true)
                                Text(
                                    text = "RECEIVING FROM ${inboundBench.fromLabel.uppercase(Locale.US)}",
                                    style = ConnektType.tag,
                                    color = c.accentText,
                                )
                                Spacer(Modifier.weight(1f))
                                Tag(if (inboundBench.crcOk) "CRC32 OK" else "MISMATCH", if (inboundBench.crcOk) Tone.Success else Tone.Danger)
                            }

                            Row(verticalAlignment = Alignment.Bottom) {
                                Text(
                                    text = String.format(Locale.US, "%.1f", inboundBench.currentMbps),
                                    style = ConnektType.display,
                                    color = c.text1,
                                )
                                Spacer(Modifier.width(6.dp))
                                Text("MB/s", style = ConnektType.label, color = c.text3, modifier = Modifier.padding(bottom = 6.dp))
                            }

                            Row {
                                Stat("Avg", String.format(Locale.US, "%.1f MB/s", inboundBench.avgMbps), Modifier.weight(1f))
                                Stat("Received", formatLongBytes(inboundBench.totalBytes), Modifier.weight(1f))
                                Stat("Packets", inboundBench.packets.toString(), Modifier.weight(1f))
                            }

                            if (inboundBench.samples.size >= 2) {
                                SparklineChart(
                                    samples = inboundBench.samples,
                                    accent = c.accent,
                                    border = c.borderSubtle,
                                    modifier = Modifier.fillMaxWidth().height(92.dp),
                                )
                            }
                            Text(
                                text = "Live inbound throughput test in progress. Screen restores automatically when sender stops.",
                                style = ConnektType.caption,
                                color = c.text3,
                            )
                        }
                    }
                }
            } else {
                // NORMAL / SENDER MODE: Throughput Test (Single or Continuous)
                item {
                    AppCard(contentPadding = PaddingValues(0.dp)) {
                        Column(modifier = Modifier.padding(16.dp)) {
                            CardHeader(
                                title = "Throughput test",
                                subtitle = "CRC32-verified speed over active USB or LAN link.",
                            )
                            Spacer(Modifier.height(14.dp))
                            FieldLabel("Target")
                            Spacer(Modifier.height(6.dp))
                            Row(
                                modifier = Modifier.horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Chip(
                                    label = "PC Hub",
                                    icon = Icons.Monitor,
                                    selected = effectiveBenchTarget == Target.PC,
                                    onClick = { target = Target.PC },
                                )
                                otherPeers.forEach { p ->
                                    Chip(
                                        label = app.displayNameFor(p.peerId, p.appName),
                                        icon = platformIcon(p.platform),
                                        selected = effectiveBenchTarget == p.peerId,
                                        onClick = { target = p.peerId },
                                    )
                                }
                            }

                            Spacer(Modifier.height(12.dp))
                            FieldLabel("Packet size")
                            Spacer(Modifier.height(6.dp))
                            Segmented(
                                options = SIZE_TABS,
                                selectedIndex = sizeIndex,
                                onSelect = { if (!continuousBench.running) sizeIndex = it },
                                mono = true,
                            )

                            Spacer(Modifier.height(12.dp))
                            FieldLabel("Mode")
                            Spacer(Modifier.height(6.dp))
                            Segmented(
                                options = listOf("Single", "Continuous"),
                                selectedIndex = continuousMode,
                                onSelect = { if (!continuousBench.running) continuousMode = it },
                            )

                            Spacer(Modifier.height(12.dp))
                            FieldLabel("Direction")
                            Spacer(Modifier.height(6.dp))
                            Segmented(
                                options = listOf("Upload", "Round-trip"),
                                selectedIndex = dirIndex,
                                onSelect = { if (!continuousBench.running) dirIndex = it },
                            )

                            Spacer(Modifier.height(16.dp))
                            if (continuousBench.running) {
                                SecondaryButton(
                                    text = "Stop Continuous Test",
                                    icon = Icons.Stop,
                                    danger = true,
                                    modifier = Modifier.fillMaxWidth(),
                                    onClick = { app.stopContinuousBenchmark() },
                                )
                            } else if (continuousMode == 1) {
                                PrimaryButton(
                                    text = "Start Continuous (${SIZE_TABS[sizeIndex]})",
                                    icon = Icons.Zap,
                                    enabled = !benchRunning,
                                    modifier = Modifier.fillMaxWidth(),
                                    onClick = {
                                        app.startContinuousBenchmark(effectiveBenchTarget, SIZES_KB[sizeIndex], mode)
                                    },
                                )
                            } else {
                                PrimaryButton(
                                    text = if (benchRunning) "Transferring..." else "Run ${SIZE_TABS[sizeIndex]} Once",
                                    icon = Icons.Zap,
                                    enabled = !benchRunning,
                                    modifier = Modifier.fillMaxWidth(),
                                    onClick = {
                                        scope.launch {
                                            val res = app.runBenchmark(effectiveBenchTarget, SIZES_KB[sizeIndex], mode)
                                            if (res.error != null) onNotify("Failed: ${res.error}")
                                        }
                                    },
                                )
                            }
                        }

                        if (benchRunning || continuousBench.running) {
                            LinearProgressIndicator(
                                modifier = Modifier.fillMaxWidth().height(2.dp),
                                color = c.accent,
                                trackColor = c.borderSubtle,
                            )
                        } else {
                            Divider()
                        }

                        val showContinuous = continuousBench.running || continuousBench.iterations > 0
                        if (showContinuous) {
                            Column(
                                modifier = Modifier.padding(16.dp),
                                verticalArrangement = Arrangement.spacedBy(12.dp),
                            ) {
                                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    StatusDot(
                                        color = if (continuousBench.running) c.accent else c.text3,
                                        size = 7.dp,
                                        pulse = continuousBench.running,
                                    )
                                    Text(
                                        text = if (continuousBench.running) {
                                            "SENDING$DOT${transportLabel(continuousBench.transport)}"
                                        } else {
                                            "STOPPED$DOT${continuousBench.iterations} packets"
                                        },
                                        style = ConnektType.tag,
                                        color = if (continuousBench.running) c.accentText else c.text3,
                                    )
                                    Spacer(Modifier.weight(1f))
                                    Tag(
                                        if (continuousBench.verified) "CRC32 OK" else "Mismatch",
                                        if (continuousBench.verified) Tone.Success else Tone.Danger,
                                    )
                                }

                                Row(verticalAlignment = Alignment.Bottom) {
                                    Text(
                                        text = String.format(Locale.US, "%.1f", continuousBench.currentMbps),
                                        style = ConnektType.display,
                                        color = c.text1,
                                    )
                                    Spacer(Modifier.width(6.dp))
                                    Text("MB/s", style = ConnektType.label, color = c.text3, modifier = Modifier.padding(bottom = 6.dp))
                                }

                                Row {
                                    Stat("Avg", String.format(Locale.US, "%.1f MB/s", continuousBench.avgMbps), Modifier.weight(1f))
                                    Stat("Total", formatLongBytes(continuousBench.totalBytes), Modifier.weight(1f))
                                    Stat("RTT", String.format(Locale.US, "%.1f ms", continuousBench.lastRttMs), Modifier.weight(1f))
                                }

                                if (continuousBench.samples.size >= 2) {
                                    SparklineChart(
                                        samples = continuousBench.samples,
                                        accent = c.accent,
                                        border = c.borderSubtle,
                                        modifier = Modifier.fillMaxWidth().height(84.dp),
                                    )
                                }
                                if (continuousBench.error != null) {
                                    Text("Error: ${continuousBench.error}", style = ConnektType.caption, color = c.danger)
                                }
                            }
                        } else if (latest != null && latest.error == null) {
                            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                Row(verticalAlignment = Alignment.Bottom) {
                                    Text(String.format(Locale.US, "%.1f", latest.mbPerSec), style = ConnektType.display, color = c.text1)
                                    Spacer(Modifier.width(6.dp))
                                    Text("MB/s", style = ConnektType.label, color = c.text3, modifier = Modifier.padding(bottom = 6.dp))
                                    Spacer(Modifier.weight(1f))
                                    Tag(if (latest.verified) "CRC32 OK" else "Mismatch", if (latest.verified) Tone.Success else Tone.Danger)
                                }
                                Row {
                                    Stat("Elapsed", String.format(Locale.US, "%.1f ms", latest.elapsedMs), Modifier.weight(1f))
                                    Stat("Size", DemoApp.formatBytes(latest.sizeKb * 1024), Modifier.weight(1f))
                                    Stat("CRC32", latest.crc32, Modifier.weight(1.1f))
                                }
                            }
                        } else {
                            Text(
                                text = latest?.error?.let { "Last run failed: $it" }
                                    ?: "Start Continuous to watch live speed across USB / LAN failover.",
                                style = ConnektType.bodySm,
                                color = if (latest?.error != null) c.danger else c.text3,
                                modifier = Modifier.padding(16.dp),
                            )
                        }
                    }
                }
            }
        } else {
            // MODE B: Live Events (Live Receiver Mode when another peer is streaming, else Sender Mode)
            if (liveEventsRx.active && !streamRunning) {
                item {
                    AppCard(contentPadding = PaddingValues(16.dp)) {
                        CardHeader(
                            title = "Receiving live events",
                            subtitle = "Screen restores automatically when sender stops.",
                            trailing = {
                                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    StatusDot(c.success, size = 7.dp, pulse = true)
                                    Text("LIVE", style = ConnektType.tag, color = c.success)
                                }
                            },
                        )
                        Spacer(Modifier.height(14.dp))
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.surface2)
                                .border(1.dp, c.border, RoundedCornerShape(10.dp))
                                .padding(horizontal = 12.dp, vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Column(modifier = Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                                Text("SENDER", style = ConnektType.tag, color = c.text3)
                                Text(liveEventsRx.lastFrom.ifBlank { "Remote" }, style = ConnektType.label, color = c.text1, maxLines = 1)
                            }
                            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                Tag(String.format(Locale.US, "%.0f /s", liveEventsRx.rateHz), Tone.Success)
                                Spacer(Modifier.height(2.dp))
                                LcIcon(Icons.Out, tint = c.accentText, size = 14.dp)
                            }
                            Column(modifier = Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                                Text("RECEIVER", style = ConnektType.tag, color = c.text3)
                                Text(myName, style = ConnektType.label, color = c.accentText, maxLines = 1)
                            }
                        }

                        Spacer(Modifier.height(14.dp))
                        Row {
                            Stat("Received", liveEventsRx.total.toString(), Modifier.weight(1f))
                            Stat("Live rate", String.format(Locale.US, "%.1f /s", liveEventsRx.rateHz), Modifier.weight(1f))
                        }

                        Spacer(Modifier.height(12.dp))
                        Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                            liveEventsRx.recent.take(6).forEach { ev ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(7.dp))
                                        .background(c.surface2)
                                        .padding(horizontal = 10.dp, vertical = 6.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    Tag("IN", Tone.Success)
                                    Text(ev.summary, style = ConnektType.monoXs, color = c.text1, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                }
                            }
                        }
                    }
                }
            } else {
                item {
                    AppCard(contentPadding = PaddingValues(16.dp)) {
                        CardHeader(
                            title = "Live events",
                            subtitle = "Real-time event stream with explicit sender and receiver.",
                            trailing = {
                                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    StatusDot(if (streamRunning) c.success else c.text3, size = 7.dp, pulse = streamRunning)
                                    Text(if (streamRunning) "LIVE" else "IDLE", style = ConnektType.tag, color = if (streamRunning) c.success else c.text3)
                                }
                            },
                        )
                        Spacer(Modifier.height(14.dp))

                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.surface2)
                                .border(1.dp, c.border, RoundedCornerShape(10.dp))
                                .padding(horizontal = 12.dp, vertical = 12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Column(modifier = Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                                Text("SENDER", style = ConnektType.tag, color = c.text3)
                                Text(myName, style = ConnektType.label, color = c.text1, maxLines = 1)
                            }
                            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                Tag("$streamRateHz /s", if (streamRunning) Tone.Success else Tone.Neutral)
                                Spacer(Modifier.height(2.dp))
                                LcIcon(Icons.Out, tint = if (streamRunning) c.accentText else c.text3, size = 14.dp)
                            }
                            Column(modifier = Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                                Text("RECEIVER", style = ConnektType.tag, color = c.text3)
                                Text(eventTargetLabel, style = ConnektType.label, color = c.accentText, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }

                        Spacer(Modifier.height(14.dp))
                        FieldLabel("Send to")
                        Spacer(Modifier.height(6.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Chip(
                                label = "PC Hub",
                                icon = Icons.Monitor,
                                selected = effectiveEventTarget == Target.PC,
                                onClick = { app.setStreamTarget(Target.PC) },
                            )
                            otherPeers.forEach { p ->
                                Chip(
                                    label = app.displayNameFor(p.peerId, p.appName),
                                    icon = platformIcon(p.platform),
                                    selected = effectiveEventTarget == p.peerId,
                                    onClick = { app.setStreamTarget(p.peerId) },
                                )
                            }
                            Chip(
                                label = "All (${otherPeers.size + 1})",
                                icon = Icons.Radio,
                                selected = effectiveEventTarget == Target.ALL,
                                onClick = { app.setStreamTarget(Target.ALL) },
                            )
                        }

                        Spacer(Modifier.height(12.dp))
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            FieldLabel("Rate")
                            Spacer(Modifier.weight(1f))
                            Text("$streamRateHz msg/s", style = ConnektType.monoSm, color = c.accentText)
                        }
                        Slider(
                            value = streamRateHz.toFloat().coerceIn(1f, 60f),
                            onValueChange = { app.setStreamRate(it.toInt().coerceIn(1, 60)) },
                            valueRange = 1f..60f,
                            colors = SliderDefaults.colors(
                                thumbColor = c.accent,
                                activeTrackColor = c.accent,
                                inactiveTrackColor = c.border,
                            ),
                        )

                        Spacer(Modifier.height(6.dp))
                        if (streamRunning) {
                            SecondaryButton(
                                text = "Stop Live Event Stream",
                                icon = Icons.Stop,
                                danger = true,
                                modifier = Modifier.fillMaxWidth(),
                                onClick = { app.stopLiveStream() },
                            )
                        } else {
                            PrimaryButton(
                                text = "Start Stream -> $eventTargetLabel",
                                icon = Icons.Play,
                                modifier = Modifier.fillMaxWidth(),
                                onClick = { app.startLiveStream(streamRateHz, effectiveEventTarget) },
                            )
                        }

                        if (liveEventsOut.isNotEmpty()) {
                            Spacer(Modifier.height(14.dp))
                            Divider()
                            Spacer(Modifier.height(10.dp))
                            Row {
                                Stat("Sent", streamSentCount.toString(), Modifier.weight(1f))
                                Stat("Target", eventTargetLabel, Modifier.weight(1f))
                            }
                            Spacer(Modifier.height(10.dp))
                            Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                                liveEventsOut.take(5).forEach { ev ->
                                    Row(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .clip(RoundedCornerShape(7.dp))
                                            .background(c.surface2)
                                            .padding(horizontal = 10.dp, vertical = 6.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    ) {
                                        Tag("OUT", Tone.Info)
                                        Text(ev.summary, style = ConnektType.monoXs, color = c.text1, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SparklineChart(
    samples: List<Double>,
    accent: Color,
    border: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        if (samples.size < 2) return@Canvas
        val maxVal = (samples.maxOrNull() ?: 1.0).coerceAtLeast(1.0) * 1.15
        val stepX = size.width / (samples.size - 1).coerceAtLeast(1)
        val linePath = Path()
        val fillPath = Path()
        samples.forEachIndexed { idx, v ->
            val x = idx * stepX
            val y = size.height - ((v / maxVal).toFloat().coerceIn(0f, 1f) * (size.height - 8f)) - 4f
            if (idx == 0) {
                linePath.moveTo(x, y)
                fillPath.moveTo(x, size.height)
                fillPath.lineTo(x, y)
            } else {
                linePath.lineTo(x, y)
                fillPath.lineTo(x, y)
            }
        }
        fillPath.lineTo(size.width, size.height)
        fillPath.close()

        drawPath(
            path = fillPath,
            brush = Brush.verticalGradient(listOf(accent.copy(alpha = 0.28f), accent.copy(alpha = 0.0f))),
        )
        drawPath(
            path = linePath,
            color = accent,
            style = Stroke(width = 2.2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
        )
        drawLine(
            color = border,
            start = Offset(0f, size.height),
            end = Offset(size.width, size.height),
            strokeWidth = 1.dp.toPx(),
        )
    }
}

private fun formatLongBytes(bytes: Long): String = when {
    bytes >= 1024L * 1024L * 1024L -> String.format(Locale.US, "%.2f GB", bytes / (1024.0 * 1024.0 * 1024.0))
    bytes >= 1024L * 1024L -> String.format(Locale.US, "%.1f MB", bytes / (1024.0 * 1024.0))
    bytes >= 1024L -> String.format(Locale.US, "%.0f KB", bytes / 1024.0)
    else -> "$bytes B"
}
