package com.adbcom.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.adbcom.demo.BenchResult
import com.adbcom.demo.BenchmarkMode
import com.adbcom.demo.DemoApp
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.PeerInfo
import kotlinx.coroutines.launch
import java.util.Locale

private val BENCH_SIZES_KB = listOf(64, 512, 1024, 4096, 8192)
private val BENCH_SIZE_LABELS = listOf("64K", "512K", "1M", "4M", "8M")
private val STREAM_RATES_HZ = listOf(5, 20, 50)
private val STREAM_RATE_LABELS = listOf("5 /s", "20 /s", "50 /s")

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
    val p = LocalStudioPalette.current
    val scope = rememberCoroutineScope()
    var benchTarget by rememberSaveable { mutableStateOf(Target.PC) }
    var benchSizeIndex by rememberSaveable { mutableIntStateOf(2) }
    var benchModeIndex by rememberSaveable { mutableIntStateOf(0) }

    val benchSizeKb = BENCH_SIZES_KB[benchSizeIndex]
    val benchMode = BenchmarkMode.entries[benchModeIndex]
    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    val latestBench = benchHistory.firstOrNull()

    LazyColumn(modifier = Modifier.fillMaxSize()) {
        // Large Payload Benchmark Band.
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 20.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                SectionEyebrow(
                    text = "Payload Benchmark",
                    trailing = {
                        Text(
                            text = "CRC32 \u00B7 max 8 MB",
                            fontFamily = JetBrainsMonoFamily,
                            fontSize = 11.sp,
                            color = p.textMuted,
                        )
                    },
                )

                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    MinimalChoicePill(
                        label = "pc",
                        selected = benchTarget == Target.PC,
                        mono = true,
                        onClick = { benchTarget = Target.PC },
                    )
                    otherPeers.forEach { peer ->
                        MinimalChoicePill(
                            label = peer.appName.ifBlank { peer.peerId },
                            selected = benchTarget == peer.peerId,
                            onClick = { benchTarget = peer.peerId },
                        )
                    }
                }

                MinimalSegmentedBar(
                    options = BENCH_SIZE_LABELS,
                    selectedIndex = benchSizeIndex,
                    mono = true,
                    onSelect = { benchSizeIndex = it },
                )

                MinimalSegmentedBar(
                    options = listOf("Upload (bench_sink)", "Round-Trip (bench_echo)"),
                    selectedIndex = benchModeIndex,
                    onSelect = { benchModeIndex = it },
                )

                StudioButton(
                    label = if (benchRunning) {
                        "Transferring ${DemoApp.formatBytes(benchSizeKb * 1024)}..."
                    } else {
                        "Run ${DemoApp.formatBytes(benchSizeKb * 1024)} ${if (benchMode == BenchmarkMode.UPLOAD) "Upload" else "Round-Trip"}"
                    },
                    primary = true,
                    enabled = !benchRunning,
                    onClick = {
                        scope.launch {
                            val res = app.runBenchmark(benchTarget, benchSizeKb, benchMode)
                            if (res.error != null) {
                                onNotify("Benchmark failed: ${res.error}")
                            } else {
                                onNotify(
                                    String.format(
                                        Locale.US,
                                        "%.2f MB/s (%s)",
                                        res.mbPerSec,
                                        if (res.verified) "CRC MATCH" else "CRC FAIL",
                                    ),
                                )
                            }
                        }
                    },
                    modifier = Modifier.fillMaxWidth(),
                )

                if (benchRunning) {
                    LinearProgressIndicator(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(2.dp),
                        color = p.textPrimary,
                        trackColor = p.border,
                    )
                }
            }

            if (latestBench != null) {
                HairlineDivider()
                if (latestBench.error != null) {
                    Text(
                        text = "Error: ${latestBench.error}",
                        fontFamily = JetBrainsMonoFamily,
                        fontSize = 12.sp,
                        color = p.err,
                        modifier = Modifier.padding(horizontal = 20.dp, vertical = 14.dp),
                    )
                } else {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(IntrinsicSize.Min),
                    ) {
                        StatColumn(
                            label = "Speed",
                            value = String.format(Locale.US, "%.2f MB/s", latestBench.mbPerSec),
                            modifier = Modifier
                                .weight(1f)
                                .padding(horizontal = 20.dp, vertical = 14.dp),
                        )
                        Box(
                            modifier = Modifier
                                .width(0.5.dp)
                                .fillMaxHeight()
                                .background(p.border),
                        )
                        StatColumn(
                            label = "Elapsed",
                            value = String.format(Locale.US, "%.1f ms", latestBench.elapsedMs),
                            modifier = Modifier
                                .weight(1f)
                                .padding(horizontal = 20.dp, vertical = 14.dp),
                        )
                    }
                    HairlineDivider()
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 20.dp, vertical = 10.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            MinimalTag(text = latestBench.transport, emphasized = true)
                            Text(
                                text = "crc32 ${latestBench.crc32}",
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 11.5.sp,
                                color = p.textSecondary,
                            )
                        }
                        MinimalTag(
                            text = if (latestBench.verified) "MATCH" else "MISMATCH",
                            tint = if (latestBench.verified) p.ok else p.err,
                        )
                    }
                }
            }
            HairlineDivider()
        }

        // SSE-style continuous event stream band.
        item {
            val rateIdx = STREAM_RATES_HZ.indexOf(streamRateHz).coerceAtLeast(1)
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 20.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                SectionEyebrow(
                    text = "Live Event Stream",
                    trailing = {
                        LiveDotLabel(
                            label = if (streamRunning) "LIVE" else "IDLE",
                            dotColor = if (streamRunning) p.ok else p.textMuted,
                            textColor = if (streamRunning) p.ok else p.textMuted,
                        )
                    },
                )

                MinimalSegmentedBar(
                    options = STREAM_RATE_LABELS,
                    selectedIndex = rateIdx,
                    mono = true,
                    onSelect = { idx -> app.setStreamRate(STREAM_RATES_HZ[idx]) },
                )

                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(IntrinsicSize.Min),
                ) {
                    StatColumn(
                        label = "Sent (post)",
                        value = streamSentCount.toString(),
                        valueColor = if (streamSentCount > 0) p.ok else p.textPrimary,
                        modifier = Modifier.weight(1f),
                    )
                    StatColumn(
                        label = "Dropped",
                        value = streamDroppedCount.toString(),
                        valueColor = if (streamDroppedCount > 0) p.warn else p.textPrimary,
                        modifier = Modifier.weight(1f),
                    )
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    StudioButton(
                        label = if (streamRunning) "Stop Stream" else "Start Stream",
                        primary = !streamRunning,
                        danger = streamRunning,
                        onClick = {
                            if (streamRunning) {
                                app.stopLiveStream()
                                onNotify("Stream stopped")
                            } else {
                                app.startLiveStream(streamRateHz)
                                onNotify("Streaming at $streamRateHz msg/s")
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = "Reset",
                        style = MaterialTheme.typography.labelMedium,
                        color = p.textSecondary,
                        modifier = Modifier
                            .clickable { app.resetStreamCounters() }
                            .padding(horizontal = 12.dp, vertical = 8.dp),
                    )
                }
            }
            HairlineDivider()
        }

        // Benchmark history table.
        if (benchHistory.isNotEmpty()) {
            item {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 20.dp, end = 8.dp, top = 12.dp, bottom = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        text = "HISTORY (${benchHistory.size})",
                        style = MaterialTheme.typography.labelSmall,
                        color = p.textMuted,
                    )
                    IconButton(onClick = { app.clearBenchHistory() }) {
                        Icon(
                            imageVector = DemoIcons.Trash,
                            contentDescription = "Clear history",
                            tint = p.textMuted,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                }
            }

            itemsIndexed(benchHistory, key = { _, item -> item.id }) { idx, item ->
                Column {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 20.dp, vertical = 11.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(3.dp),
                        ) {
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                MinimalTag(text = item.transport)
                                Text(
                                    text = "${DemoApp.formatBytes(item.sizeKb * 1024)} \u00B7 ${if (item.mode == BenchmarkMode.UPLOAD) "upload" else "echo"}",
                                    fontFamily = JetBrainsMonoFamily,
                                    fontSize = 12.sp,
                                    color = p.textPrimary,
                                )
                            }
                            Text(
                                text = if (item.error != null) {
                                    item.error
                                } else {
                                    String.format(Locale.US, "%s \u00B7 %s \u00B7 %.1f ms", item.timestamp, item.target, item.elapsedMs)
                                },
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 11.sp,
                                color = if (item.error != null) p.err else p.textMuted,
                            )
                        }
                        Column(horizontalAlignment = Alignment.End) {
                            Text(
                                text = if (item.error != null) "--" else String.format(Locale.US, "%.2f MB/s", item.mbPerSec),
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = p.textPrimary,
                            )
                            Text(
                                text = if (item.verified) "MATCH" else "FAIL",
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 10.sp,
                                color = if (item.verified) p.ok else p.err,
                            )
                        }
                    }
                    if (idx < benchHistory.lastIndex) {
                        HairlineDivider(modifier = Modifier.padding(start = 20.dp))
                    }
                }
            }
        }

        item { Spacer(Modifier.height(24.dp)) }
    }
}
