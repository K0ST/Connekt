package com.adbcom.demo.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.adbcom.demo.DemoApp
import com.adbcom.demo.InspectorEntry
import com.adbcom.demo.LogDirection

private val FILTER_LABELS = listOf("All", "In", "Out", "RPC", "Err")

@Composable
fun InspectorTab(
    logs: List<InspectorEntry>,
    onClear: () -> Unit,
) {
    val p = LocalStudioPalette.current
    var filterIndex by rememberSaveable { mutableIntStateOf(0) }

    val filtered = logs.filter { entry ->
        when (filterIndex) {
            0 -> true
            1 -> entry.direction == LogDirection.IN_DATA || entry.direction == LogDirection.IN_REQ
            2 -> entry.direction == LogDirection.OUT_DATA || entry.direction == LogDirection.OUT_REQ
            3 -> entry.direction == LogDirection.IN_REQ || entry.direction == LogDirection.OUT_REQ
            else -> entry.direction == LogDirection.ERROR
        }
    }

    Column(modifier = Modifier.fillMaxSize()) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 20.dp, end = 8.dp, top = 12.dp, bottom = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            MinimalSegmentedBar(
                options = FILTER_LABELS,
                selectedIndex = filterIndex,
                onSelect = { filterIndex = it },
                modifier = Modifier.weight(1f),
            )
            Spacer(Modifier.width(4.dp))
            IconButton(onClick = onClear) {
                Icon(
                    imageVector = DemoIcons.Trash,
                    contentDescription = "Clear log",
                    tint = p.textMuted,
                    modifier = Modifier.size(17.dp),
                )
            }
        }
        HairlineDivider()

        if (filtered.isEmpty()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 40.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = "No events",
                    style = MaterialTheme.typography.titleSmall,
                    color = p.textSecondary,
                )
                Text(
                    text = "Frames, RPCs, and transport changes stream here.",
                    style = MaterialTheme.typography.bodySmall,
                    color = p.textMuted,
                )
            }
        } else {
            LazyColumn(modifier = Modifier.fillMaxSize()) {
                itemsIndexed(filtered, key = { _, e -> e.id }) { idx, entry ->
                    InspectorRow(entry)
                    if (idx < filtered.lastIndex) {
                        HairlineDivider(modifier = Modifier.padding(start = 20.dp))
                    }
                }
                item { Spacer(Modifier.height(24.dp)) }
            }
        }
    }
}

@Composable
private fun InspectorRow(entry: InspectorEntry) {
    val p = LocalStudioPalette.current
    val (tag, tint) = directionStyle(entry.direction, p)
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 20.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(7.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                MinimalTag(text = tag, tint = tint)
                Text(
                    text = entry.channel,
                    fontFamily = JetBrainsMonoFamily,
                    fontSize = 11.5.sp,
                    color = p.textPrimary,
                )
                if (entry.sizeBytes > 0) {
                    Text(
                        text = DemoApp.formatBytes(entry.sizeBytes),
                        fontFamily = JetBrainsMonoFamily,
                        fontSize = 11.sp,
                        color = p.textMuted,
                    )
                }
            }
            Text(
                text = entry.timestamp,
                fontFamily = JetBrainsMonoFamily,
                fontSize = 10.5.sp,
                color = p.textMuted,
            )
        }

        Text(
            text = entry.peer,
            fontFamily = JetBrainsMonoFamily,
            fontSize = 10.5.sp,
            color = p.textMuted,
        )

        Text(
            text = entry.summary,
            fontFamily = JetBrainsMonoFamily,
            fontSize = 12.sp,
            lineHeight = 17.sp,
            color = p.textSecondary,
        )
    }
}

private fun directionStyle(dir: LogDirection, p: StudioPalette): Pair<String, Color?> = when (dir) {
    LogDirection.IN_DATA -> "IN" to p.ok
    LogDirection.OUT_DATA -> "OUT" to null
    LogDirection.IN_REQ -> "IN REQ" to p.ok
    LogDirection.OUT_REQ -> "REQ" to null
    LogDirection.ERROR -> "ERR" to p.err
    LogDirection.SYSTEM -> "SYS" to null
}
