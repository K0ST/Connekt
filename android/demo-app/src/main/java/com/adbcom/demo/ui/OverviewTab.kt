package com.adbcom.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.adbcom.demo.DemoApp
import com.adbcom.demo.LogDirection
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.PeerInfo

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun OverviewTab(
    app: DemoApp,
    state: ConnectionState,
    peers: List<PeerInfo>,
    onNotify: (String) -> Unit,
    onSelectPeerForPlayground: (String) -> Unit,
) {
    val p = LocalStudioPalette.current
    val clipboard = LocalClipboardManager.current
    var lanUrl by rememberSaveable { mutableStateOf("ws://192.168.1.100:9527/ws") }

    val (headline, dotColor, subline) = when (state) {
        is ConnectionState.Connected -> Triple(
            "Connected",
            p.ok,
            "${state.activeTransport.wireName} active \u00B7 ${state.allTransports.size} transport${if (state.allTransports.size == 1) "" else "s"}",
        )
        is ConnectionState.Connecting -> Triple(
            "Connecting",
            p.warn,
            "Waiting for PC adbcom-daemon",
        )
        is ConnectionState.Disconnected -> Triple(
            "Offline",
            p.err,
            "No active links",
        )
    }

    LazyColumn(modifier = Modifier.fillMaxSize()) {
        // Hero connection band.
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 22.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                SectionEyebrow(
                    text = "Hub Connection",
                    trailing = {
                        LiveDotLabel(
                            label = when (state) {
                                is ConnectionState.Connected -> state.activeTransport.wireName.uppercase()
                                is ConnectionState.Connecting -> "WAIT"
                                is ConnectionState.Disconnected -> "OFF"
                            },
                            dotColor = dotColor,
                        )
                    },
                )

                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(
                        text = headline,
                        style = MaterialTheme.typography.headlineSmall,
                        color = p.textPrimary,
                    )
                    Text(
                        text = subline,
                        fontFamily = JetBrainsMonoFamily,
                        fontSize = 12.sp,
                        color = p.textSecondary,
                    )
                }

                if (state is ConnectionState.Connected) {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        state.allTransports.forEach { t ->
                            val active = t == state.activeTransport
                            MinimalTag(
                                text = if (active) "${t.wireName} *" else t.wireName,
                                emphasized = active,
                            )
                        }
                    }
                }

                // Minimal inset peer ID bar.
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(p.surfaceSubtle)
                        .border(0.75.dp, p.border, RoundedCornerShape(8.dp))
                        .padding(start = 12.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = "PEER ID",
                            style = MaterialTheme.typography.labelSmall,
                            color = p.textMuted,
                        )
                        Text(
                            text = Adbcom.peerId,
                            fontFamily = JetBrainsMonoFamily,
                            fontSize = 12.sp,
                            color = p.textPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    IconButton(
                        onClick = {
                            clipboard.setText(AnnotatedString(Adbcom.peerId))
                            onNotify("Copied ${Adbcom.peerId}")
                        },
                    ) {
                        Icon(
                            imageVector = DemoIcons.Copy,
                            contentDescription = "Copy peer ID",
                            tint = p.textSecondary,
                            modifier = Modifier.size(17.dp),
                        )
                    }
                }
            }
            HairlineDivider()
        }

        // LAN WebSocket transport band.
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp, vertical = 20.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                SectionEyebrow(
                    text = "LAN WebSocket",
                    trailing = {
                        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            Text(
                                text = "10.0.2.2",
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 11.sp,
                                color = p.textSecondary,
                                modifier = Modifier.clickable { lanUrl = "ws://10.0.2.2:9527/ws" },
                            )
                            Text(
                                text = "127.0.0.1",
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 11.sp,
                                color = p.textSecondary,
                                modifier = Modifier.clickable { lanUrl = "ws://127.0.0.1:9527/ws" },
                            )
                        }
                    },
                )

                MinimalTextInput(
                    value = lanUrl,
                    onValueChange = { lanUrl = it },
                    placeholder = "ws://192.168.1.100:9527/ws",
                    mono = true,
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    StudioButton(
                        label = "Connect LAN",
                        primary = true,
                        onClick = {
                            val trimmed = lanUrl.trim()
                            if (trimmed.isEmpty()) {
                                onNotify("Enter a ws:// URL")
                            } else {
                                Adbcom.transports.connectLan(trimmed)
                                app.recordLog(
                                    LogDirection.SYSTEM,
                                    "transport",
                                    "lan",
                                    "connectLan($trimmed)",
                                )
                                onNotify("Connecting LAN...")
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )
                    StudioButton(
                        label = "Disconnect",
                        onClick = {
                            Adbcom.transports.disconnectLan()
                            app.recordLog(
                                LogDirection.SYSTEM,
                                "transport",
                                "lan",
                                "disconnectLan()",
                            )
                            onNotify("LAN disconnected")
                        },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
            HairlineDivider()
        }

        // Online peers band header.
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = 20.dp, end = 20.dp, top = 20.dp, bottom = 10.dp),
            ) {
                SectionEyebrow(
                    text = "Online Peers",
                    trailing = {
                        Text(
                            text = peers.size.toString(),
                            fontFamily = JetBrainsMonoFamily,
                            fontSize = 11.5.sp,
                            color = p.textMuted,
                        )
                    },
                )
            }
        }

        if (peers.isEmpty()) {
            item {
                Text(
                    text = "No online peers detected.",
                    style = MaterialTheme.typography.bodySmall,
                    color = p.textMuted,
                    modifier = Modifier.padding(horizontal = 20.dp, vertical = 14.dp),
                )
            }
        } else {
            itemsIndexed(peers, key = { _, peer -> peer.peerId }) { idx, peer ->
                val isSelf = peer.peerId == Adbcom.peerId
                Column {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable(enabled = !isSelf) {
                                onSelectPeerForPlayground(peer.peerId)
                            }
                            .padding(horizontal = 20.dp, vertical = 13.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(3.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text(
                                    text = peer.appName.ifBlank { peer.packageName },
                                    style = MaterialTheme.typography.titleSmall,
                                    color = p.textPrimary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (isSelf) {
                                    MinimalTag(text = "SELF", emphasized = true)
                                }
                            }
                            Text(
                                text = peer.peerId,
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 11.5.sp,
                                color = p.textMuted,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            val links = peer.transports.ifEmpty { listOf(peer.activeTransport) }
                                .joinToString(" / ") { t ->
                                    if (t == peer.activeTransport) "${t.wireName.uppercase()}*" else t.wireName.uppercase()
                                }
                            Text(
                                text = "$links  \u00B7  ${peer.model.ifBlank { "Android" }}  \u00B7  pid ${peer.pid}",
                                fontFamily = JetBrainsMonoFamily,
                                fontSize = 11.sp,
                                color = p.textSecondary,
                            )
                        }

                        if (!isSelf) {
                            Spacer(Modifier.width(8.dp))
                            Icon(
                                imageVector = DemoIcons.ArrowRight,
                                contentDescription = "Open in Playground",
                                tint = p.textMuted,
                                modifier = Modifier.size(16.dp),
                            )
                        }
                    }
                    if (idx < peers.lastIndex) {
                        HairlineDivider(modifier = Modifier.padding(start = 20.dp))
                    }
                }
            }
        }

        item { Spacer(Modifier.height(24.dp)) }
    }
}

@Composable
fun MinimalTextInput(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    mono: Boolean = false,
    singleLine: Boolean = true,
    minLines: Int = 1,
    modifier: Modifier = Modifier,
) {
    val p = LocalStudioPalette.current
    Box(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(7.dp))
            .background(p.surfaceSubtle)
            .border(0.75.dp, p.border, RoundedCornerShape(7.dp))
            .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        if (value.isEmpty()) {
            Text(
                text = placeholder,
                fontFamily = if (mono) JetBrainsMonoFamily else InterFontFamily,
                fontSize = 12.5.sp,
                color = p.textMuted,
            )
        }
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = singleLine,
            minLines = minLines,
            textStyle = TextStyle(
                fontFamily = if (mono) JetBrainsMonoFamily else InterFontFamily,
                fontSize = 12.5.sp,
                lineHeight = 18.sp,
                color = p.textPrimary,
            ),
            cursorBrush = SolidColor(p.textPrimary),
            modifier = Modifier.fillMaxWidth(),
        )
    }
}
