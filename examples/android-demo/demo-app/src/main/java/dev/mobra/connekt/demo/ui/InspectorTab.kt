package dev.mobra.connekt.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.mobra.connekt.demo.DemoApp
import dev.mobra.connekt.demo.InspectorEntry
import dev.mobra.connekt.demo.LogDirection

private val FILTERS = listOf("All", "In", "Out", "RPC", "Errors")
private const val DOT = " \u00B7 "

@Composable
fun InspectorTab(
    logs: List<InspectorEntry>,
    onClear: () -> Unit,
) {
    val c = ConnektTheme.colors
    var filter by rememberSaveable { mutableIntStateOf(0) }
    val filtered = logs.filter { e ->
        when (filter) {
            1 -> e.direction == LogDirection.IN_DATA || e.direction == LogDirection.IN_REQ
            2 -> e.direction == LogDirection.OUT_DATA || e.direction == LogDirection.OUT_REQ
            3 -> e.direction == LogDirection.IN_REQ || e.direction == LogDirection.OUT_REQ
            4 -> e.direction == LogDirection.ERROR
            else -> true
        }
    }

    Column(modifier = Modifier.fillMaxSize()) {
        Row(
            modifier = Modifier.padding(start = 16.dp, end = 4.dp, top = 12.dp, bottom = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Segmented(options = FILTERS, selectedIndex = filter, onSelect = { filter = it }, modifier = Modifier.weight(1f))
            Spacer(Modifier.width(4.dp))
            IconAction(icon = Icons.Trash, contentDescription = "Clear log", onClick = onClear, tint = c.text3)
        }

        if (filtered.isEmpty()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 32.dp, vertical = 56.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                IconTile(Icons.Logs, tint = c.text3, size = 44.dp)
                Text("Nothing logged yet", style = ConnektType.heading, color = c.text2)
                Text(
                    "Frames, RPCs, and transport changes appear here in real time.",
                    style = ConnektType.desc,
                    color = c.text3,
                )
            }
        } else {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 24.dp),
            ) {
                item {
                    Text(
                        if (filtered.size > MAX_ROWS) "Latest $MAX_ROWS of ${filtered.size} events" else "${filtered.size} event${if (filtered.size == 1) "" else "s"}",
                        style = ConnektType.caption,
                        color = c.text3,
                        modifier = Modifier.padding(start = 4.dp, bottom = 8.dp),
                    )
                }
                item {
                    AppCard(contentPadding = PaddingValues(0.dp)) {
                        val rows = filtered.take(MAX_ROWS)
                        rows.forEachIndexed { index, entry ->
                            LogRow(entry, last = index == rows.lastIndex)
                        }
                    }
                }
            }
        }
    }
}

private const val MAX_ROWS = 120

@Composable
private fun LogRow(entry: InspectorEntry, last: Boolean) {
    val c = ConnektTheme.colors
    val (icon, tint) = when (entry.direction) {
        LogDirection.IN_DATA, LogDirection.IN_REQ -> Icons.In to c.text2
        LogDirection.OUT_DATA, LogDirection.OUT_REQ -> Icons.Out to c.text2
        LogDirection.ERROR -> Icons.Alert to c.danger
        LogDirection.SYSTEM -> Icons.Terminal to c.text3
    }
    val kind = when (entry.direction) {
        LogDirection.IN_REQ, LogDirection.OUT_REQ -> "RPC"
        LogDirection.IN_DATA, LogDirection.OUT_DATA -> "DATA"
        LogDirection.ERROR -> "ERROR"
        LogDirection.SYSTEM -> "SYSTEM"
    }
    Column(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.padding(start = 14.dp, end = 14.dp, top = 12.dp, bottom = 12.dp),
            verticalAlignment = Alignment.Top,
        ) {
            Box(
                modifier = Modifier
                    .size(28.dp)
                    .clip(CircleShape)
                    .background(if (entry.direction == LogDirection.ERROR) c.dangerBg else c.surface2),
                contentAlignment = Alignment.Center,
            ) {
                LcIcon(icon, tint = tint, size = 15.dp)
            }
            Spacer(Modifier.width(12.dp))
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        entry.channel,
                        style = ConnektType.mono.copy(fontWeight = FontWeight.Medium),
                        color = c.text1,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    Spacer(Modifier.width(8.dp))
                    Tag(kind, if (entry.direction == LogDirection.ERROR) Tone.Danger else Tone.Neutral)
                    Spacer(Modifier.weight(1f))
                    Text(entry.timestamp.take(8), style = ConnektType.monoXs, color = c.text3)
                }
                Text(
                    entry.summary,
                    style = ConnektType.bodySm,
                    color = c.text2,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = buildString {
                        append(entry.peer)
                        if (entry.sizeBytes > 0) append(DOT).append(DemoApp.formatBytes(entry.sizeBytes))
                    },
                    style = ConnektType.monoXs,
                    color = c.text3,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (!last) Divider(modifier = Modifier.padding(start = 54.dp))
    }
}
