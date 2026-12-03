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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Build
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Delete
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.adbcom.demo.BenchResult
import com.adbcom.demo.BenchmarkMode
import com.adbcom.demo.DemoApp
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.PeerInfo
import kotlinx.coroutines.launch
import java.util.Locale

private val BENCH_SIZES_KB = listOf(
    64 to "64 KB",
    512 to "512 KB",
    1024 to "1 MB",
    4096 to "4 MB",
    8192 to "8 MB",
)

private val STREAM_RATES_HZ = listOf(5, 20, 50)

@OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)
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
    val scope = rememberCoroutineScope()
    var benchTarget by rememberSaveable { mutableStateOf(Target.PC) }
    var benchSizeKb by rememberSaveable { mutableIntStateOf(1024) }
    var benchModeName by rememberSaveable { mutableStateOf(BenchmarkMode.UPLOAD.name) }
    val benchMode = BenchmarkMode.valueOf(benchModeName)

    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    val latestBench = benchHistory.firstOrNull()

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // Large Payload Benchmark Lab (up to 8 MB).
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
                        title = "Large Payload Benchmark (Up to 8 MB)",
                        subtitle = "Zero-copy binary transfer with IEEE 802.3 CRC32 verification",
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
                            selected = benchTarget == Target.PC,
                            onClick = { benchTarget = Target.PC },
                            label = { Text("PC Hub (Web Debugger)") },
                        )
                        otherPeers.forEach { p ->
                            FilterChip(
                                selected = benchTarget == p.peerId,
                                onClick = { benchTarget = p.peerId },
                                label = { Text(p.appName.ifBlank { p.peerId }) },
                            )
                        }
                    }

                    Text(
                        text = "PAYLOAD SIZE",
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        BENCH_SIZES_KB.forEach { (kb, label) ->
                            FilterChip(
                                selected = benchSizeKb == kb,
                                onClick = { benchSizeKb = kb },
                                label = { Text(label, fontFamily = FontFamily.Monospace) },
                            )
                        }
                    }

                    SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                        BenchmarkMode.entries.forEachIndexed { index, mode ->
                            SegmentedButton(
                                selected = benchMode == mode,
                                onClick = { benchModeName = mode.name },
                                shape = SegmentedButtonDefaults.itemShape(
                                    index = index,
                                    count = BenchmarkMode.entries.size,
                                ),
                                label = {
                                    Text(
                                        text = if (mode == BenchmarkMode.UPLOAD) "Upload" else "Round-Trip",
                                    )
                                },
                            )
                        }
                    }

                    Button(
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
                    ) {
                        Icon(Icons.Rounded.Build, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(8.dp))
                        Text(
                            if (benchRunning) {
                                "Transferring ${DemoApp.formatBytes(benchSizeKb * 1024)}..."
                            } else {
                                "Run ${DemoApp.formatBytes(benchSizeKb * 1024)} ${if (benchMode == BenchmarkMode.UPLOAD) "Upload" else "Round-Trip"}"
                            },
                        )
                    }

                    if (benchRunning) {
                        LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                    }

                    if (latestBench != null) {
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                        if (latestBench.error != null) {
                            Text(
                                text = "Last error: ${latestBench.error}",
                                style = MaterialTheme.typography.bodySmall,
                                color = SemanticColors.Rose,
                                fontFamily = FontFamily.Monospace,
                            )
                        } else {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                MetricTile(
                                    label = "Throughput",
                                    value = String.format(Locale.US, "%.2f MB/s", latestBench.mbPerSec),
                                    valueColor = MaterialTheme.colorScheme.primary,
                                    modifier = Modifier.weight(1f),
                                )
                                MetricTile(
                                    label = "Elapsed",
                                    value = String.format(Locale.US, "%.1f ms", latestBench.elapsedMs),
                                    modifier = Modifier.weight(1f),
                                )
                            }
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Row(
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    TransportBadge(wireName = latestBench.transport, isActive = true)
                                    Text(
                                        text = "crc32=${latestBench.crc32}",
                                        style = MaterialTheme.typography.bodySmall,
                                        fontFamily = FontFamily.Monospace,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                StatusPill(
                                    label = if (latestBench.verified) "CRC MATCH" else "MISMATCH",
                                    color = if (latestBench.verified) SemanticColors.Emerald else SemanticColors.Rose,
                                )
                            }
                        }
                    }

                    Text(
                        text = "Tip: Keep PC Web Debugger open (Auto-Respond ON) to benchmark Android -> PC directly.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }

        // SSE-style continuous event stream card.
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
                        title = "SSE-Style Continuous Event Stream",
                        subtitle = "High-frequency post() telemetry on network & log channels (also remote-controllable via PC stream_ctl)",
                        trailing = {
                            StatusPill(
                                label = if (streamRunning) "LIVE" else "IDLE",
                                color = if (streamRunning) SemanticColors.Emerald else MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        },
                    )

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        STREAM_RATES_HZ.forEach { hz ->
                            FilterChip(
                                selected = streamRateHz == hz,
                                onClick = { app.setStreamRate(hz) },
                                label = { Text("$hz msg/s", fontFamily = FontFamily.Monospace) },
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        MetricTile(
                            label = "Sent (post=true)",
                            value = streamSentCount.toString(),
                            valueColor = SemanticColors.Emerald,
                            modifier = Modifier.weight(1f),
                        )
                        MetricTile(
                            label = "Dropped",
                            value = streamDroppedCount.toString(),
                            valueColor = if (streamDroppedCount > 0) SemanticColors.Amber else MaterialTheme.colorScheme.onSurface,
                            modifier = Modifier.weight(1f),
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Button(
                            onClick = {
                                if (streamRunning) {
                                    app.stopLiveStream()
                                    onNotify("Stopped live event stream")
                                } else {
                                    app.startLiveStream(streamRateHz)
                                    onNotify("Streaming at $streamRateHz msg/s -> PC Live Stream tab")
                                }
                            },
                            colors = ButtonDefaults.buttonColors(
                                containerColor = if (streamRunning) SemanticColors.Rose else SemanticColors.Emerald,
                            ),
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(
                                imageVector = if (streamRunning) Icons.Rounded.Close else Icons.Rounded.PlayArrow,
                                contentDescription = null,
                                modifier = Modifier.size(18.dp),
                            )
                            Spacer(Modifier.width(6.dp))
                            Text(if (streamRunning) "Stop Live Stream" else "Start Live Stream")
                        }

                        TextButton(onClick = { app.resetStreamCounters() }) {
                            Text("Reset")
                        }
                    }
                }
            }
        }

        // Benchmark history table (compare ADB vs LAN).
        if (benchHistory.isNotEmpty()) {
            item {
                CardSectionTitle(
                    title = "Benchmark History (${benchHistory.size})",
                    subtitle = "Compare ADB USB vs LAN Wi-Fi throughput side by side",
                    trailing = {
                        IconButton(onClick = { app.clearBenchHistory() }) {
                            Icon(Icons.Rounded.Delete, contentDescription = "Clear benchmark history")
                        }
                    },
                )
            }

            items(benchHistory, key = { it.id }) { item ->
                OutlinedCard(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 14.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                TransportBadge(wireName = item.transport)
                                Text(
                                    text = "${DemoApp.formatBytes(item.sizeKb * 1024)} ${if (item.mode == BenchmarkMode.UPLOAD) "UL" else "RT"}",
                                    style = MaterialTheme.typography.labelLarge,
                                    fontFamily = FontFamily.Monospace,
                                    fontWeight = FontWeight.SemiBold,
                                )
                            }
                            Text(
                                text = if (item.error != null) {
                                    "ERR: ${item.error}"
                                } else {
                                    String.format(
                                        Locale.US,
                                        "%s -> %s | %.1f ms",
                                        item.timestamp,
                                        item.target,
                                        item.elapsedMs,
                                    )
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = if (item.error != null) SemanticColors.Rose else MaterialTheme.colorScheme.onSurfaceVariant,
                                fontFamily = FontFamily.Monospace,
                            )
                        }

                        Column(horizontalAlignment = Alignment.End) {
                            Text(
                                text = if (item.error != null) "--" else String.format(Locale.US, "%.2f MB/s", item.mbPerSec),
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Bold,
                                fontFamily = FontFamily.Monospace,
                                color = if (item.verified) MaterialTheme.colorScheme.primary else SemanticColors.Rose,
                            )
                            Text(
                                text = when {
                                    item.error != null -> "FAIL"
                                    item.verified -> "MATCH"
                                    else -> "MISMATCH"
                                },
                                style = MaterialTheme.typography.labelSmall,
                                color = if (item.verified) SemanticColors.Emerald else SemanticColors.Rose,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                }
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }
}
