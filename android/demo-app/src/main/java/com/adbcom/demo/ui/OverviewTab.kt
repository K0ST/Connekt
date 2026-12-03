package com.adbcom.demo.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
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
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Phone
import androidx.compose.material.icons.rounded.Send
import androidx.compose.material.icons.rounded.Share
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SuggestionChip
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.adbcom.demo.BuildConfig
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
    val clipboard = LocalClipboardManager.current
    var lanUrl by rememberSaveable { mutableStateOf("ws://192.168.1.100:9527/ws") }

    val (statusLabel, statusColor, statusDetail) = when (state) {
        is ConnectionState.Connected -> Triple(
            "Connected (${state.activeTransport.wireName.uppercase()})",
            SemanticColors.Emerald,
            "Active priority link: ${state.activeTransport.wireName} | ${state.allTransports.size} transport(s) merged",
        )
        is ConnectionState.Connecting -> Triple(
            "Connecting...",
            SemanticColors.Amber,
            "Waiting for PC adbcom-daemon over USB ADB reverse or LAN WebSocket",
        )
        is ConnectionState.Disconnected -> Triple(
            "Disconnected",
            SemanticColors.Rose,
            "No active transport links",
        )
    }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // Hero connection card.
        item {
            ElevatedCard(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(18.dp),
            ) {
                Column(
                    modifier = Modifier.padding(18.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "Instance: ${BuildConfig.DEMO_LABEL}",
                                style = MaterialTheme.typography.labelMedium,
                                color = MaterialTheme.colorScheme.primary,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = "Hub Connection",
                                style = MaterialTheme.typography.headlineSmall,
                                fontWeight = FontWeight.Bold,
                            )
                        }
                        StatusPill(label = statusLabel, color = statusColor)
                    }

                    Text(
                        text = statusDetail,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )

                    if (state is ConnectionState.Connected) {
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            state.allTransports.forEach { t ->
                                TransportBadge(
                                    wireName = t.wireName,
                                    isActive = t == state.activeTransport,
                                )
                            }
                        }
                    }

                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "PEER ID",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Text(
                                text = Adbcom.peerId,
                                style = MaterialTheme.typography.bodyMedium,
                                fontFamily = FontFamily.Monospace,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        IconButton(
                            onClick = {
                                clipboard.setText(AnnotatedString(Adbcom.peerId))
                                onNotify("Copied peerId: ${Adbcom.peerId}")
                            },
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Share,
                                contentDescription = "Copy peer ID",
                            )
                        }
                    }
                }
            }
        }

        // LAN WebSocket transport control card.
        item {
            OutlinedCard(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(16.dp),
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    CardSectionTitle(
                        title = "Multi-Link LAN Transport",
                        subtitle = "Adbcom.transports.connectLan() / disconnectLan() with automatic ADB > LAN failover",
                    )

                    OutlinedTextField(
                        value = lanUrl,
                        onValueChange = { lanUrl = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text("PC Daemon WebSocket URL") },
                        placeholder = { Text("ws://192.168.x.x:9527/ws") },
                        singleLine = true,
                    )

                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        SuggestionChip(
                            onClick = { lanUrl = "ws://10.0.2.2:9527/ws" },
                            label = { Text("Emulator 10.0.2.2") },
                        )
                        SuggestionChip(
                            onClick = { lanUrl = "ws://127.0.0.1:9527/ws" },
                            label = { Text("Localhost 127.0.0.1") },
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        FilledTonalButton(
                            onClick = {
                                val trimmed = lanUrl.trim()
                                if (trimmed.isEmpty()) {
                                    onNotify("Enter a ws:// or wss:// URL first")
                                } else {
                                    Adbcom.transports.connectLan(trimmed)
                                    app.recordLog(
                                        LogDirection.SYSTEM,
                                        "transport",
                                        "lan",
                                        "Connecting LAN WS: $trimmed",
                                    )
                                    onNotify("Connecting LAN WS...")
                                }
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(Icons.Rounded.Check, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Connect LAN")
                        }

                        OutlinedButton(
                            onClick = {
                                Adbcom.transports.disconnectLan()
                                app.recordLog(
                                    LogDirection.SYSTEM,
                                    "transport",
                                    "lan",
                                    "Disconnected LAN WS transport",
                                )
                                onNotify("LAN transport disconnected")
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(Icons.Rounded.Close, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Disconnect")
                        }
                    }
                }
            }
        }

        // Online peers section header.
        item {
            CardSectionTitle(
                title = "Online Peers (${peers.size})",
                subtitle = "Tap another app peer to open Playground targeted at it",
            )
        }

        if (peers.isEmpty()) {
            item {
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(14.dp),
                    color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.6f),
                ) {
                    Column(
                        modifier = Modifier.padding(24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.Phone,
                            contentDescription = null,
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.size(28.dp),
                        )
                        Text(
                            text = "No peers visible yet",
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Text(
                            text = "Start adbcom-daemon on your PC over USB or Wi-Fi to discover peers.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        } else {
            items(peers, key = { it.peerId }) { peer ->
                val isSelf = peer.peerId == Adbcom.peerId
                OutlinedCard(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable(enabled = !isSelf) {
                            onSelectPeerForPlayground(peer.peerId)
                        },
                    shape = RoundedCornerShape(14.dp),
                    border = BorderStroke(
                        width = if (isSelf) 1.5.dp else 1.dp,
                        color = if (isSelf) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outlineVariant,
                    ),
                ) {
                    Column(
                        modifier = Modifier.padding(14.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Text(
                                text = peer.appName.ifBlank { peer.packageName },
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                                modifier = Modifier.weight(1f),
                            )
                            if (isSelf) {
                                StatusPill(label = "THIS APP", color = MaterialTheme.colorScheme.primary)
                            } else {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Icon(
                                        imageVector = Icons.Rounded.Send,
                                        contentDescription = null,
                                        modifier = Modifier.size(14.dp),
                                        tint = MaterialTheme.colorScheme.primary,
                                    )
                                    Spacer(Modifier.width(4.dp))
                                    Text(
                                        text = "Message",
                                        style = MaterialTheme.typography.labelMedium,
                                        color = MaterialTheme.colorScheme.primary,
                                    )
                                }
                            }
                        }

                        Text(
                            text = peer.peerId,
                            style = MaterialTheme.typography.bodySmall,
                            fontFamily = FontFamily.Monospace,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )

                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            val links = peer.transports.ifEmpty { listOf(peer.activeTransport) }
                            links.forEach { t ->
                                TransportBadge(
                                    wireName = t.wireName,
                                    isActive = t == peer.activeTransport,
                                )
                            }
                            Surface(
                                shape = RoundedCornerShape(8.dp),
                                color = MaterialTheme.colorScheme.surfaceVariant,
                            ) {
                                Text(
                                    text = "${peer.model.ifBlank { "Android" }} / pid ${peer.pid}",
                                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }
            }
        }

        item { Spacer(Modifier.height(12.dp)) }
    }
}
