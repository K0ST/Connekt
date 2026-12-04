package com.adbcom.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LinearProgressIndicator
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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.adbcom.demo.BenchResult
import com.adbcom.demo.BenchmarkMode
import com.adbcom.demo.DemoApp
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.PeerInfo
import kotlinx.coroutines.launch
import java.util.Locale

private val SIZES_KB = listOf(64, 512, 1024, 4096, 8192)
private val SIZE_TABS = listOf("64K", "512K", "1M", "4M", "8M")
private val SIZE_WORDS = listOf("64 KB", "512 KB", "1 MB", "4 MB", "8 MB")
private val RATES_HZ = listOf(5, 20, 50)
private const val DOT = " \u00B7 "

@Composable
fun DataStreamTab(
    app: DemoApp,
    peers: List<PeerInfo>,
    benchRunning: Boolean,
    benchHistory: List<BenchResult>,
    streamRunning: Boolean,
    streamRateHz: Int,
    streamSentCount: Long,
    streamDroppedCount: Long,
    onNotify: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val scope = rememberCoroutineScope()
    var target by rememberSaveable { mutableStateOf(Target.PC) }
    var sizeIndex by rememberSaveable { mutableIntStateOf(4) }
    var modeIndex by rememberSaveable { mutableIntStateOf(0) }
    val mode = BenchmarkMode.entries[modeIndex]
    val latest = benchHistory.firstOrNull()
    val maxSpeed = benchHistory.maxOfOrNull { it.mbPerSec }?.takeIf { it > 0 } ?: 1.0

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // Throughput test. The hero number is the only large element on the screen.
        item {
            AppCard(contentPadding = PaddingValues(0.dp)) {
                Column(modifier = Modifier.padding(16.dp)) {
                    CardHeader(title = "Throughput test", subtitle = "Deterministic payload, verified end to end with CRC32.")
                    Spacer(Modifier.height(16.dp))
                    FieldLabel("Target")
                    Spacer(Modifier.height(8.dp))
                    Row(modifier = Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        Chip(label = "PC", icon = Icons.Terminal, selected = target == Target.PC, onClick = { target = Target.PC })
                        peers.filter { it.peerId != Adbcom.peerId }.forEach { p ->
                            Chip(label = p.appName.ifBlank { p.peerId }, icon = Icons.Smartphone, selected = target == p.peerId, onClick = { target = p.peerId })
                        }
                    }
                    Spacer(Modifier.height(14.dp))
                    FieldLabel("Payload size")
                    Spacer(Modifier.height(8.dp))
                    Segmented(options = SIZE_TABS, selectedIndex = sizeIndex, onSelect = { sizeIndex = it }, mono = true)
                    Spacer(Modifier.height(14.dp))
                    FieldLabel("Mode")
                    Spacer(Modifier.height(8.dp))
                    Segmented(options = listOf("Upload", "Round-trip"), selectedIndex = modeIndex, onSelect = { modeIndex = it })
                    Spacer(Modifier.height(16.dp))
                    PrimaryButton(
                        text = if (benchRunning) "Transferring ${SIZE_WORDS[sizeIndex]}" else "Run ${SIZE_WORDS[sizeIndex]} ${if (mode == BenchmarkMode.UPLOAD) "upload" else "round-trip"}",
                        icon = Icons.Zap,
                        enabled = !benchRunning,
                        modifier = Modifier.fillMaxWidth(),
                        onClick = {
                            scope.launch {
                                val res = app.runBenchmark(target, SIZES_KB[sizeIndex], mode)
                                onNotify(
                                    if (res.error != null) "Failed: ${res.error}"
                                    else String.format(Locale.US, "%.2f MB/s, %s", res.mbPerSec, if (res.verified) "checksum verified" else "checksum mismatch"),
                                )
                            }
                        },
                    )
                }
                if (benchRunning) {
                    LinearProgressIndicator(
                        modifier = Modifier.fillMaxWidth().height(2.dp),
                        color = c.accent,
                        trackColor = c.borderSubtle,
                    )
                } else {
                    Divider()
                }
                if (latest == null || latest.error != null) {
                    Text(
                        text = latest?.error?.let { "Last run failed: $it" } ?: "No results yet. Keep the PC debugger open to benchmark against pc.",
                        style = AdbComType.bodySm,
                        color = if (latest?.error != null) c.danger else c.text3,
                        modifier = Modifier.padding(16.dp),
                    )
                } else {
                    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                        Row(verticalAlignment = Alignment.Bottom) {
                            Text(String.format(Locale.US, "%.2f", latest.mbPerSec), style = AdbComType.display, color = c.text1)
                            Spacer(Modifier.width(6.dp))
                            Text("MB/s", style = AdbComType.label, color = c.text3, modifier = Modifier.padding(bottom = 6.dp))
                            Spacer(Modifier.weight(1f))
                            Tag(if (latest.verified) "Verified" else "Mismatch", if (latest.verified) Tone.Success else Tone.Danger, modifier = Modifier.padding(bottom = 9.dp))
                        }
                        Row {
                            Stat("Elapsed", String.format(Locale.US, "%.0f ms", latest.elapsedMs), Modifier.weight(1f))
                            Stat("Payload", DemoApp.formatBytes(latest.sizeKb * 1024), Modifier.weight(1f))
                            Stat("CRC32", latest.crc32, Modifier.weight(1.1f))
                        }
                    }
                }
            }
        }

        // Live stream.
        item {
            val rateIndex = RATES_HZ.indexOf(streamRateHz).coerceAtLeast(0)
            AppCard {
                CardHeader(
                    title = "Live event stream",
                    subtitle = "post() network and log events at a fixed rate.",
                    trailing = {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            StatusDot(if (streamRunning) c.success else c.text3, size = 6.dp, pulse = streamRunning)
                            Spacer(Modifier.width(6.dp))
                            Text(if (streamRunning) "LIVE" else "IDLE", style = AdbComType.tag, color = if (streamRunning) c.success else c.text3)
                        }
                    },
                )
                Spacer(Modifier.height(16.dp))
                Segmented(options = RATES_HZ.map { "$it/s" }, selectedIndex = rateIndex, onSelect = { app.setStreamRate(RATES_HZ[it]) }, mono = true)
                Spacer(Modifier.height(16.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Overline("Delivered")
                        Text(streamSentCount.toString(), style = AdbComType.metric, color = c.text1)
                    }
                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Overline("Dropped")
                        Text(streamDroppedCount.toString(), style = AdbComType.metric, color = if (streamDroppedCount > 0) c.warning else c.text1)
                    }
                    TextAction("Reset", onClick = { app.resetStreamCounters() })
                }
                Spacer(Modifier.height(16.dp))
                SecondaryButton(
                    text = if (streamRunning) "Stop stream" else "Start stream",
                    icon = if (streamRunning) Icons.Stop else Icons.Play,
                    danger = streamRunning,
                    modifier = Modifier.fillMaxWidth(),
                    onClick = {
                        if (streamRunning) {
                            app.stopLiveStream()
                            onNotify("Stream stopped")
                        } else {
                            app.resetStreamCounters()
                            app.startLiveStream(streamRateHz)
                            onNotify("Streaming at $streamRateHz events/s")
                        }
                    },
                )
            }
        }

        // History.
        if (benchHistory.isNotEmpty()) {
            item {
                AppCard(contentPadding = PaddingValues(top = 16.dp, bottom = 6.dp)) {
                    Column(modifier = Modifier.padding(horizontal = 16.dp)) {
                        CardHeader(
                            title = "History",
                            trailing = { TextAction("Clear", onClick = { app.clearBenchHistory() }) },
                        )
                    }
                    Spacer(Modifier.height(6.dp))
                    benchHistory.take(12).forEachIndexed { index, item ->
                        if (index > 0) Divider(modifier = Modifier.padding(start = 16.dp))
                        HistoryRow(item, maxSpeed)
                    }
                }
            }
        }
    }
}

@Composable
private fun HistoryRow(item: BenchResult, maxSpeed: Double) {
    val c = AdbComTheme.colors
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        LcIcon(transportIcon(item.transport), tint = c.text2, size = 18.dp)
        Spacer(Modifier.width(14.dp))
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                text = "${DemoApp.formatBytes(item.sizeKb * 1024)} ${if (item.mode == BenchmarkMode.UPLOAD) "upload" else "round-trip"}",
                style = AdbComType.label,
                color = c.text1,
            )
            Text(
                text = if (item.error != null) item.error else "${item.timestamp.take(8)}$DOT${transportLabel(item.transport)}$DOT${String.format(Locale.US, "%.0f ms", item.elapsedMs)}",
                style = AdbComType.monoXs,
                color = if (item.error != null) c.danger else c.text3,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(5.dp)) {
            Text(
                text = if (item.error != null) "--" else String.format(Locale.US, "%.2f MB/s", item.mbPerSec),
                style = AdbComType.monoSm,
                color = if (item.verified) c.text1 else c.danger,
            )
            Box(
                modifier = Modifier
                    .width(64.dp)
                    .height(3.dp)
                    .clip(RoundedCornerShape(2.dp))
                    .background(c.surface3),
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxHeight()
                        .fillMaxWidth((item.mbPerSec / maxSpeed).toFloat().coerceIn(0.02f, 1f))
                        .clip(RoundedCornerShape(2.dp))
                        .background(if (item.verified) c.accent else c.danger),
                )
            }
        }
    }
}
