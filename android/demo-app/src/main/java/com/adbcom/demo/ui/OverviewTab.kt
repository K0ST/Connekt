package com.adbcom.demo.ui

import androidx.compose.foundation.clickable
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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.adbcom.demo.DemoApp
import com.adbcom.demo.LogDirection
import com.adbcom.demo.TrafficPulse
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.protocol.TransportKind

private const val DOT = " \u00B7 "

@Composable
fun OverviewTab(
    app: DemoApp,
    state: ConnectionState,
    peers: List<PeerInfo>,
    pulses: List<TrafficPulse>,
    onNotify: (String) -> Unit,
    onSelectPeerForPlayground: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val clipboard = LocalClipboardManager.current
    var lanUrl by rememberSaveable { mutableStateOf("ws://192.168.1.100:9527/ws") }

    val connected = state as? ConnectionState.Connected
    val links = connected?.allTransports.orEmpty()
    val active = connected?.activeTransport
    val lanLinked = links.any { it.wireName == TransportKind.LAN.wireName }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // First screen hero: live interactive hub topology.
        item {
            TopologyCard(
                app = app,
                state = state,
                peers = peers,
                pulses = pulses,
                onNotify = onNotify,
                onSelectPeer = onSelectPeerForPlayground,
            )
        }

        // Connection details card.
        item {
            AppCard(contentPadding = PaddingValues(0.dp)) {
                Column(
                    modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 14.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Overline("Hub connection")
                    val (headline, tone) = when (state) {
                        is ConnectionState.Connected -> "Connected" to Tone.Success
                        is ConnectionState.Connecting -> "Connecting" to Tone.Warning
                        is ConnectionState.Disconnected -> "Offline" to Tone.Danger
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        StatusDot(color = toneColor(tone), size = 10.dp, pulse = state is ConnectionState.Connecting)
                        Spacer(Modifier.width(10.dp))
                        Text(text = headline, style = AdbComType.title, color = c.text1)
                    }
                    Text(
                        text = when (state) {
                            is ConnectionState.Connected ->
                                "Routing over ${transportLabel(state.activeTransport.wireName)}$DOT${links.size} link${if (links.size == 1) "" else "s"} available"
                            is ConnectionState.Connecting -> "Waiting for adbcom-daemon on the PC"
                            is ConnectionState.Disconnected -> "No transport is configured"
                        },
                        style = AdbComType.bodySm,
                        color = c.text2,
                    )
                }
                Divider()
                TransportRow(
                    wire = "adb",
                    title = "USB",
                    detail = "adb reverse tcp:19527",
                    state = when {
                        active?.wireName == "adb" -> LinkState.Active
                        links.any { it.wireName == "adb" } -> LinkState.Standby
                        else -> LinkState.Off
                    },
                )
                Divider(modifier = Modifier.padding(start = 56.dp))
                TransportRow(
                    wire = "lan",
                    title = "LAN WebSocket",
                    detail = if (lanLinked) "Connected" else "Not configured",
                    state = when {
                        active?.wireName == "lan" -> LinkState.Active
                        lanLinked -> LinkState.Standby
                        else -> LinkState.Off
                    },
                )
                Divider()
                Row(
                    modifier = Modifier.padding(start = 16.dp, end = 4.dp, top = 10.dp, bottom = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Overline("Peer ID")
                        Text(
                            text = Adbcom.peerId,
                            style = AdbComType.monoSm,
                            color = c.text1,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    IconAction(
                        icon = Icons.Copy,
                        contentDescription = "Copy peer ID",
                        onClick = {
                            clipboard.setText(AnnotatedString(Adbcom.peerId))
                            onNotify("Peer ID copied")
                        },
                    )
                }
            }
        }

        // LAN link management. Connecting is the single primary action of this screen.
        item {
            AppCard {
                if (lanLinked) {
                    CardHeader(
                        title = "LAN link",
                        subtitle = "Wi-Fi link is up. USB stays preferred while the cable is connected.",
                        trailing = { Tag("Linked", Tone.Success) },
                    )
                    Spacer(Modifier.height(14.dp))
                    SecondaryButton(
                        text = "Disconnect LAN",
                        icon = Icons.Unlink,
                        danger = true,
                        modifier = Modifier.fillMaxWidth(),
                        onClick = {
                            Adbcom.transports.disconnectLan()
                            app.recordLog(LogDirection.SYSTEM, "transport", "lan", "disconnectLan()")
                            onNotify("LAN link removed")
                        },
                    )
                } else {
                    CardHeader(
                        title = "Add LAN link",
                        subtitle = "Connect over Wi-Fi alongside USB. Traffic fails over automatically.",
                    )
                    Spacer(Modifier.height(14.dp))
                    InputField(value = lanUrl, onValueChange = { lanUrl = it }, placeholder = "ws://host:9527/ws")
                    Spacer(Modifier.height(8.dp))
                    Row(
                        modifier = Modifier.horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Chip(label = "10.0.2.2", selected = lanUrl == "ws://10.0.2.2:9527/ws", mono = true, small = true, onClick = { lanUrl = "ws://10.0.2.2:9527/ws" })
                        Chip(label = "127.0.0.1", selected = lanUrl == "ws://127.0.0.1:9527/ws", mono = true, small = true, onClick = { lanUrl = "ws://127.0.0.1:9527/ws" })
                    }
                    Spacer(Modifier.height(14.dp))
                    PrimaryButton(
                        text = "Connect",
                        icon = Icons.Link,
                        modifier = Modifier.fillMaxWidth(),
                        onClick = {
                            val url = lanUrl.trim()
                            if (url.isEmpty()) {
                                onNotify("Enter a ws:// URL")
                            } else {
                                Adbcom.transports.connectLan(url)
                                app.recordLog(LogDirection.SYSTEM, "transport", "lan", "connectLan($url)")
                                onNotify("Connecting to $url")
                            }
                        },
                    )
                }
            }
        }

        // Online peers.
        item {
            AppCard(contentPadding = PaddingValues(top = 16.dp, bottom = 6.dp)) {
                Column(modifier = Modifier.padding(horizontal = 16.dp)) {
                    CardHeader(
                        title = "Online peers",
                        subtitle = "Tap a peer to call it from the API tab.",
                        trailing = { Text(text = peers.size.toString(), style = AdbComType.mono, color = c.text3) },
                    )
                }
                Spacer(Modifier.height(8.dp))
                if (peers.isEmpty()) {
                    Text(
                        text = "No peers yet. Start adbcom-daemon on your PC.",
                        style = AdbComType.bodySm,
                        color = c.text3,
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                    )
                }
                peers.forEachIndexed { index, peer ->
                    if (index > 0) Divider(modifier = Modifier.padding(start = 64.dp))
                    PeerRow(peer = peer, onClick = { onSelectPeerForPlayground(peer.peerId) })
                }
            }
        }
    }
}

private enum class LinkState { Active, Standby, Off }

@Composable
private fun TransportRow(wire: String, title: String, detail: String, state: LinkState) {
    val c = AdbComTheme.colors
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        LcIcon(transportIcon(wire), tint = if (state == LinkState.Off) c.text3 else c.text1, size = 20.dp)
        Spacer(Modifier.width(20.dp))
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
            Text(text = title, style = AdbComType.label, color = if (state == LinkState.Off) c.text2 else c.text1)
            Text(text = detail, style = AdbComType.monoXs, color = c.text3)
        }
        when (state) {
            LinkState.Active -> Tag("Active", Tone.Success)
            LinkState.Standby -> Tag("Standby")
            LinkState.Off -> Text(text = "Off", style = AdbComType.caption, color = c.text3)
        }
    }
}

@Composable
private fun PeerRow(peer: PeerInfo, onClick: () -> Unit) {
    val c = AdbComTheme.colors
    val isSelf = peer.peerId == Adbcom.peerId
    val links = peer.transports.ifEmpty { listOf(peer.activeTransport) }
        .sortedByDescending { it == peer.activeTransport }
        .joinToString(" + ") { transportLabel(it.wireName) }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(enabled = !isSelf, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconTile(Icons.Smartphone, tint = if (isSelf) c.text1 else c.text2)
        Spacer(Modifier.width(12.dp))
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = peer.appName.ifBlank { peer.packageName },
                    style = AdbComType.label.copy(fontSize = AdbComType.body.fontSize),
                    color = c.text1,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (isSelf) Tag("This app")
            }
            Text(
                text = "${peer.model.ifBlank { "Android" }}$DOT$links",
                style = AdbComType.bodySm.copy(fontSize = AdbComType.caption.fontSize),
                color = c.text3,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (!isSelf) LcIcon(Icons.ChevronRight, tint = c.text3, size = 18.dp)
    }
}
