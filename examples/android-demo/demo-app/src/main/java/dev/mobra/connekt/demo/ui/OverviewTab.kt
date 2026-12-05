package dev.mobra.connekt.demo.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.mobra.connekt.demo.BuildConfig
import dev.mobra.connekt.demo.DemoApp
import dev.mobra.connekt.demo.HubFeedItem
import dev.mobra.connekt.demo.LogDirection
import dev.mobra.connekt.demo.TrafficPulse
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.protocol.TransportKind
import kotlinx.coroutines.launch
import java.util.Locale

private const val DOT = " \u00B7 "

@Composable
fun OverviewTab(
    app: DemoApp,
    state: ConnectionState,
    peers: List<PeerInfo>,
    pulses: List<TrafficPulse>,
    hubFeed: List<HubFeedItem>,
    hubSubChannel: String?,
    selectedTarget: String,
    onSelectTarget: (String) -> Unit,
    onNotify: (String) -> Unit,
) {
    val c = ConnektTheme.colors
    val scope = rememberCoroutineScope()
    val otherPeers = peers.filter { it.peerId != Connekt.peerId }
    val effectiveTarget = when {
        selectedTarget == Target.PC || selectedTarget == Target.ALL -> selectedTarget
        otherPeers.any { it.peerId == selectedTarget } -> selectedTarget
        else -> Target.PC
    }
    val targetLabel = when (effectiveTarget) {
        Target.PC -> "PC Hub"
        Target.ALL -> "All (${otherPeers.size + 1})"
        else -> app.displayNameFor(effectiveTarget)
    }

    // Action tab inside the focused node card: 0 = Request, 1 = Send, 2 = Subscribe.
    var actionIndex by rememberSaveable { mutableIntStateOf(0) }
    var reqChannel by rememberSaveable { mutableStateOf("echo") }
    var sendChannel by rememberSaveable { mutableStateOf("chat") }
    var subChannelInput by rememberSaveable { mutableStateOf("chat") }
    var payloadText by rememberSaveable { mutableStateOf("hello from ${app.myName.value}") }
    var busy by rememberSaveable { mutableStateOf(false) }
    var showLinkDetails by rememberSaveable { mutableStateOf(false) }
    var lanUrl by rememberSaveable { mutableStateOf("ws://192.168.1.100:9527/ws") }

    val connected = state as? ConnectionState.Connected
    val links = connected?.allTransports.orEmpty()
    val active = connected?.activeTransport
    val lanLinked = links.any { it.wireName == TransportKind.LAN.wireName }
    val isBroadcast = effectiveTarget == Target.ALL

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // 1. Live Interactive Topology Hero
        item {
            TopologyCard(
                app = app,
                state = state,
                peers = peers,
                pulses = pulses,
                selectedTarget = effectiveTarget,
                onNotify = onNotify,
                onSelectPeer = { next ->
                    onSelectTarget(next)
                    if (next == Target.ALL && actionIndex == 0) {
                        actionIndex = 1
                    }
                },
            )
        }

        // 2. Focused Node Interaction Card (Request / Send / Subscribe)
        item {
            AppCard(contentPadding = PaddingValues(16.dp)) {
                val targetPeer = otherPeers.firstOrNull { it.peerId == effectiveTarget }
                val targetIcon = when {
                    effectiveTarget == Target.PC -> Icons.Monitor
                    targetPeer != null -> platformIcon(targetPeer.platform)
                    else -> null
                }
                val targetSubtitle = when {
                    isBroadcast -> "Broadcast to every online peer"
                    effectiveTarget == Target.PC -> "PC Hub \u00B7 pc"
                    targetPeer != null -> formatPlatformDevice(targetPeer.platform, targetPeer.model)
                    else -> effectiveTarget
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (targetIcon != null) {
                        LcIcon(targetIcon, tint = if (connected != null) c.accentText else c.text3, size = 15.dp)
                    } else {
                        StatusDot(color = if (connected != null) c.success else c.danger, size = 8.dp)
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = "Target: $targetLabel",
                            style = ConnektType.heading,
                            color = c.text1,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = targetSubtitle,
                            style = ConnektType.monoXs,
                            color = c.text3,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (hubSubChannel != null) {
                        Tag("SUB $hubSubChannel", Tone.Info)
                    }
                }

                Spacer(Modifier.height(12.dp))
                Segmented(
                    options = listOf("Request", "Send", "Subscribe"),
                    selectedIndex = actionIndex,
                    onSelect = { actionIndex = it },
                )
                Spacer(Modifier.height(14.dp))

                when (actionIndex) {
                    0 -> {
                        FieldLabel("Channel")
                        Spacer(Modifier.height(6.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            listOf("echo", "device_info").forEach { ch ->
                                Chip(
                                    label = ch,
                                    selected = reqChannel == ch,
                                    small = true,
                                    onClick = { reqChannel = ch },
                                )
                            }
                        }
                        if (reqChannel == "echo") {
                            Spacer(Modifier.height(10.dp))
                            FieldLabel("Message")
                            Spacer(Modifier.height(6.dp))
                            InputField(
                                value = payloadText,
                                onValueChange = { payloadText = it },
                                placeholder = "Enter message to echo...",
                            )
                        }
                        Spacer(Modifier.height(12.dp))
                        PrimaryButton(
                            text = if (busy) "Waiting reply..." else "Send Request -> $targetLabel",
                            icon = Icons.ArrowLeftRight,
                            enabled = !busy && connected != null && !isBroadcast,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                busy = true
                                scope.launch {
                                    val body = if (reqChannel == "device_info") "" else payloadText
                                    val res = app.hubRequest(effectiveTarget, reqChannel, body)
                                    busy = false
                                    if (res.isError) onNotify(res.text)
                                }
                            },
                        )
                        if (isBroadcast) {
                            Spacer(Modifier.height(6.dp))
                            Text(
                                text = "RPC requires a single target. Tap PC Hub or a phone in the topology above.",
                                style = ConnektType.caption,
                                color = c.text3,
                            )
                        }
                    }

                    1 -> {
                        FieldLabel("Channel")
                        Spacer(Modifier.height(6.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            listOf("chat", "notify").forEach { ch ->
                                Chip(
                                    label = ch,
                                    selected = sendChannel == ch,
                                    small = true,
                                    onClick = { sendChannel = ch },
                                )
                            }
                        }
                        Spacer(Modifier.height(10.dp))
                        FieldLabel("Message")
                        Spacer(Modifier.height(6.dp))
                        InputField(
                            value = payloadText,
                            onValueChange = { payloadText = it },
                            placeholder = "Type a message...",
                        )
                        Spacer(Modifier.height(12.dp))
                        PrimaryButton(
                            text = "Send -> $targetLabel",
                            icon = Icons.Send,
                            enabled = !busy && connected != null && payloadText.isNotBlank(),
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                busy = true
                                scope.launch {
                                    val ok = app.hubSend(effectiveTarget, sendChannel, payloadText)
                                    busy = false
                                    if (ok) onNotify("Sent to $targetLabel")
                                }
                            },
                        )
                    }

                    else -> {
                        FieldLabel("Channel to subscribe")
                        Spacer(Modifier.height(6.dp))
                        Row(
                            modifier = Modifier.horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            listOf("chat", "notify", "*").forEach { ch ->
                                Chip(
                                    label = if (ch == "*") "* (all)" else ch,
                                    selected = subChannelInput == ch,
                                    small = true,
                                    onClick = { subChannelInput = ch },
                                )
                            }
                        }
                        Spacer(Modifier.height(12.dp))
                        val isActiveSub = hubSubChannel == subChannelInput
                        if (isActiveSub) {
                            SecondaryButton(
                                text = "Unsubscribe ($hubSubChannel)",
                                icon = Icons.Stop,
                                danger = true,
                                modifier = Modifier.fillMaxWidth(),
                                onClick = {
                                    app.toggleHubSubscribe(null)
                                    onNotify("Unsubscribed")
                                },
                            )
                        } else {
                            PrimaryButton(
                                text = "Subscribe ($subChannelInput)",
                                icon = Icons.Radio,
                                modifier = Modifier.fillMaxWidth(),
                                onClick = {
                                    app.toggleHubSubscribe(subChannelInput)
                                    onNotify("Listening on $subChannelInput")
                                },
                            )
                        }
                    }
                }

                // Inline live response & message feed
                Spacer(Modifier.height(14.dp))
                Divider()
                Spacer(Modifier.height(10.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Overline("Recent activity")
                    Spacer(Modifier.weight(1f))
                    if (hubFeed.isNotEmpty()) {
                        Text(
                            text = "Clear",
                            style = ConnektType.caption,
                            color = c.text3,
                            modifier = Modifier.clickable { app.clearHubFeed() },
                        )
                    }
                }
                Spacer(Modifier.height(8.dp))
                if (hubFeed.isEmpty()) {
                    Text(
                        text = "Replies and subscribed messages appear here in real time.",
                        style = ConnektType.bodySm,
                        color = c.text3,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        hubFeed.take(6).forEach { item ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(c.surface2)
                                    .padding(horizontal = 10.dp, vertical = 8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                val badgeTone = when {
                                    item.isError -> Tone.Danger
                                    item.kind == "REQ" -> Tone.Success
                                    item.kind == "SUB" -> Tone.Info
                                    else -> Tone.Neutral
                                }
                                val badgeText = if (item.elapsedMs != null && !item.isError) {
                                    String.format(Locale.US, "%.1fms", item.elapsedMs)
                                } else {
                                    item.kind
                                }
                                Tag(badgeText, badgeTone)
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        text = item.text,
                                        style = ConnektType.monoSm,
                                        color = if (item.isError) c.danger else c.text1,
                                        maxLines = 2,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    Text(
                                        text = "${item.channel}$DOT${item.peer}$DOT${item.timestamp}",
                                        style = ConnektType.monoXs,
                                        color = c.text3,
                                        maxLines = 1,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. Compact Collapsible Connection & LAN Details
        item {
            AppCard(contentPadding = PaddingValues(0.dp)) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { showLinkDetails = !showLinkDetails }
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    StatusDot(
                        color = when (state) {
                            is ConnectionState.Connected -> c.success
                            is ConnectionState.Connecting -> c.warning
                            is ConnectionState.Disconnected -> c.danger
                        },
                        size = 8.dp,
                    )
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = when (state) {
                                is ConnectionState.Connected -> "Connected (${transportLabel(state.activeTransport.wireName)})"
                                is ConnectionState.Connecting -> "Connecting to PC daemon..."
                                is ConnectionState.Disconnected -> "Offline"
                            },
                            style = ConnektType.label,
                            color = c.text1,
                        )
                        Text(
                            text = "${links.size} link${if (links.size == 1) "" else "s"} active${DOT}Tap for USB / LAN settings",
                            style = ConnektType.caption,
                            color = c.text3,
                        )
                    }
                    LcIcon(
                        id = Icons.ChevronRight,
                        tint = c.text3,
                        size = 16.dp,
                        modifier = Modifier.rotate(if (showLinkDetails) 90f else 0f),
                    )
                }

                if (showLinkDetails) {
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
                        detail = if (lanLinked) "Connected" else "Optional Wi-Fi failover",
                        state = when {
                            active?.wireName == "lan" -> LinkState.Active
                            lanLinked -> LinkState.Standby
                            else -> LinkState.Off
                        },
                    )
                    Divider()
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        FieldLabel("LAN WebSocket URL")
                        InputField(
                            value = lanUrl,
                            onValueChange = { lanUrl = it },
                            placeholder = "ws://192.168.x.x:9527/ws",
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            SecondaryButton(
                                text = "Connect LAN",
                                icon = Icons.Wifi,
                                modifier = Modifier.weight(1f),
                                onClick = {
                                    val url = lanUrl.trim()
                                    if (url.isNotEmpty()) {
                                        Connekt.transports.connectLan(url)
                                        app.recordLog(LogDirection.SYSTEM, "transport", "lan", "connectLan($url)")
                                        onNotify("Connecting LAN...")
                                    }
                                },
                            )
                            if (lanLinked) {
                                SecondaryButton(
                                    text = "Disconnect",
                                    danger = true,
                                    modifier = Modifier.weight(1f),
                                    onClick = {
                                        Connekt.transports.disconnectLan()
                                        onNotify("LAN disconnected")
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

private enum class LinkState { Active, Standby, Off }

@Composable
private fun TransportRow(
    wire: String,
    title: String,
    detail: String,
    state: LinkState,
) {
    val c = ConnektTheme.colors
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            modifier = Modifier
                .clip(RoundedCornerShape(8.dp))
                .background(c.surface2)
                .border(1.dp, c.border, RoundedCornerShape(8.dp))
                .padding(8.dp),
        ) {
            LcIcon(
                id = transportIcon(wire),
                tint = if (state == LinkState.Active) c.accentText else c.text2,
                size = 16.dp,
            )
        }
        Spacer(Modifier.width(12.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(title, style = ConnektType.label, color = c.text1)
            Text(detail, style = ConnektType.monoXs, color = c.text3, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        val (tagLabel, tone) = when (state) {
            LinkState.Active -> "Active" to Tone.Success
            LinkState.Standby -> "Standby" to Tone.Info
            LinkState.Off -> "Off" to Tone.Neutral
        }
        Tag(tagLabel, tone)
    }
}
