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
import androidx.compose.runtime.remember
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
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.DiscoveredHubInfo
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
    val otherPeers = peers.filter { it.peerId != ConnektClient.peerId }
    val targetAvailable = deliveryTarget(selectedTarget, otherPeers) != null
    val targetLabel = when (selectedTarget) {
        Target.PC -> "PC Hub"
        Target.ALL -> "All (${otherPeers.size + 1})"
        else -> app.displayNameFor(selectedTarget)
    }

    // Action tab inside the focused node card: 0 = Request, 1 = Send, 2 = Subscribe.
    var actionIndex by rememberSaveable { mutableIntStateOf(0) }
    var reqChannel by rememberSaveable { mutableStateOf("echo") }
    var sendChannel by rememberSaveable { mutableStateOf("chat") }
    var subChannelInput by rememberSaveable { mutableStateOf("chat") }
    var payloadText by rememberSaveable { mutableStateOf("hello from ${app.myName.value}") }
    var busy by remember { mutableStateOf(false) }
    var showLinkDetails by rememberSaveable { mutableStateOf(false) }
    var lanUrl by rememberSaveable { mutableStateOf("ws://192.168.1.100:9527/ws") }
    var pairingTab by rememberSaveable { mutableIntStateOf(0) }
    var pairingCodeInput by rememberSaveable { mutableStateOf("") }
    var pairingBusy by remember { mutableStateOf(false) }
    var pairingStatus by remember { mutableStateOf<String?>(null) }
    var approvalSas by remember { mutableStateOf<String?>(null) }
    var discoveredHubs by remember { mutableStateOf<List<DiscoveredHubInfo>>(emptyList()) }
    var pairedIds by remember { mutableStateOf(ConnektClient.transports.pairedHubIds()) }
    var showQrPairingDialog by remember { mutableStateOf(false) }

    androidx.compose.runtime.LaunchedEffect(state) {
        pairedIds = ConnektClient.transports.pairedHubIds()
    }

    if (showQrPairingDialog) {
        QrConnectDialog(
            initialUrl = "",
            onDismiss = { showQrPairingDialog = false },
            onConnectUrl = { payload ->
                showQrPairingDialog = false
                if (payload.startsWith("ws://") || payload.startsWith("wss://")) {
                    ConnektClient.transports.connectLan(payload)
                    onNotify("Connecting over Wi-Fi...")
                } else {
                    pairingBusy = true
                    pairingStatus = "Pairing via QR / code..."
                    scope.launch {
                        runCatching { ConnektClient.pairWithCode(payload) }
                            .onSuccess { paired ->
                                pairedIds = ConnektClient.transports.pairedHubIds()
                                pairingStatus = "Paired (${paired.method.name}) with ${paired.hubId.take(10)}"
                                app.recordLog(LogDirection.SYSTEM, "pairing", "lan", pairingStatus!!)
                                onNotify("Wireless pairing succeeded")
                            }
                            .onFailure { err ->
                                pairingStatus = "Failed: ${err.message}"
                                app.recordLog(LogDirection.ERROR, "pairing", "lan", err.message ?: "Pairing failed")
                                onNotify(err.message ?: "Pairing failed")
                            }
                        pairingBusy = false
                    }
                }
            },
        )
    }

    val connected = state as? ConnectionState.Connected
    val links = connected?.allTransports.orEmpty()
    val active = connected?.activeTransport
    val lanLinked = links.any { it.wireName == TransportKind.LAN.wireName }
    val isBroadcast = selectedTarget == Target.ALL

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
                selectedTarget = selectedTarget,
                onNotify = onNotify,
                onSelectPeer = { next ->
                    onSelectTarget(next)
                    if (next == Target.ALL && actionIndex == 0) {
                        actionIndex = 1
                    }
                },
            )
        }

        // 1.5 Wireless Pairing Card (QR / 6-Digit CPace Code / LAN Discovery & Approval SAS)
        item {
            AppCard(contentPadding = PaddingValues(16.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    LcIcon(Icons.Wifi, tint = c.accentText, size = 16.dp)
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Wireless Pairing", style = ConnektType.heading, color = c.text1)
                        Text(
                            "Pair without USB via QR, 6-digit code, or Hub approval",
                            style = ConnektType.caption,
                            color = c.text3,
                        )
                    }
                    Tag("${pairedIds.size} paired", if (pairedIds.isNotEmpty()) Tone.Success else Tone.Neutral)
                }

                Spacer(Modifier.height(12.dp))
                Segmented(
                    options = listOf("Code / QR", "Discover & Approve"),
                    selectedIndex = pairingTab,
                    onSelect = { pairingTab = it },
                )
                Spacer(Modifier.height(12.dp))

                if (pairingTab == 0) {
                    FieldLabel("6-Digit Code or connekt://pair URI")
                    Spacer(Modifier.height(6.dp))
                    InputField(
                        value = pairingCodeInput,
                        onValueChange = { pairingCodeInput = it },
                        placeholder = "482-915 or connekt://pair?...",
                    )
                    Spacer(Modifier.height(10.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        PrimaryButton(
                            text = if (pairingBusy) "Pairing..." else "Pair with Code",
                            icon = Icons.Link,
                            enabled = !pairingBusy && pairingCodeInput.isNotBlank(),
                            modifier = Modifier.weight(1f),
                            onClick = {
                                val raw = pairingCodeInput.trim()
                                pairingBusy = true
                                pairingStatus = "Verifying code on LAN..."
                                approvalSas = null
                                scope.launch {
                                    runCatching { ConnektClient.pairWithCode(raw) }
                                        .onSuccess { paired ->
                                            pairedIds = ConnektClient.transports.pairedHubIds()
                                            pairingCodeInput = ""
                                            pairingStatus = "Paired with ${paired.hubId.take(10)} (${paired.method.name})"
                                            app.recordLog(LogDirection.SYSTEM, "pairing", "lan", pairingStatus!!)
                                            onNotify("Paired over Wi-Fi")
                                        }
                                        .onFailure { err ->
                                            pairingStatus = "Error: ${err.message}"
                                            app.recordLog(LogDirection.ERROR, "pairing", "lan", err.message ?: "Pairing failed")
                                            onNotify(err.message ?: "Pairing failed")
                                        }
                                    pairingBusy = false
                                }
                            },
                        )
                        SecondaryButton(
                            text = "Scan QR",
                            icon = Icons.QrCode,
                            enabled = !pairingBusy,
                            onClick = { showQrPairingDialog = true },
                        )
                    }
                } else {
                    PrimaryButton(
                        text = if (pairingBusy) "Working..." else "Scan LAN Hubs",
                        icon = Icons.Wifi,
                        enabled = !pairingBusy,
                        modifier = Modifier.fillMaxWidth(),
                        onClick = {
                            pairingBusy = true
                            approvalSas = null
                            pairingStatus = "Scanning local network..."
                            scope.launch {
                                runCatching { ConnektClient.discoverHubs(2_500L) }
                                    .onSuccess { hubs ->
                                        discoveredHubs = hubs
                                        pairedIds = ConnektClient.transports.pairedHubIds()
                                        pairingStatus = if (hubs.isEmpty()) {
                                            "No pairable Hubs found on this Wi-Fi"
                                        } else {
                                            "Found ${hubs.size} Hub(s)"
                                        }
                                    }
                                    .onFailure { err ->
                                        pairingStatus = "Scan error: ${err.message}"
                                    }
                                pairingBusy = false
                            }
                        },
                    )
                    if (approvalSas != null) {
                        Spacer(Modifier.height(10.dp))
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.accentSubtle)
                                .border(1.dp, c.accent, RoundedCornerShape(10.dp))
                                .padding(12.dp),
                        ) {
                            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                Text("Confirm on PC Hub", style = ConnektType.caption, color = c.text2)
                                Text(
                                    text = "SAS Code: ${approvalSas!!.take(3)}-${approvalSas!!.drop(3)}",
                                    style = ConnektType.heading,
                                    color = c.accentText,
                                )
                            }
                        }
                    }
                    if (discoveredHubs.isNotEmpty()) {
                        Spacer(Modifier.height(10.dp))
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            discoveredHubs.forEach { hub ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedCornerShape(10.dp))
                                        .background(c.surface2)
                                        .border(1.dp, c.border, RoundedCornerShape(10.dp))
                                        .padding(10.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            text = hub.name,
                                            style = ConnektType.label,
                                            color = c.text1,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        val methodsLabel = if (hub.pairingMethods.isEmpty()) {
                                            "idle"
                                        } else {
                                            hub.pairingMethods.joinToString(", ") { it.name.lowercase() }
                                        }
                                        Text(
                                            text = "${hub.hubId.take(10)}$DOT$methodsLabel",
                                            style = ConnektType.monoXs,
                                            color = c.text3,
                                            maxLines = 1,
                                        )
                                    }
                                    SecondaryButton(
                                        text = if (hub.alreadyPaired) "Re-pair" else "Request",
                                        enabled = !pairingBusy && hub.supportsApproval,
                                        onClick = {
                                            pairingBusy = true
                                            approvalSas = null
                                            pairingStatus = "Requesting approval from ${hub.name}..."
                                            scope.launch {
                                                runCatching {
                                                    ConnektClient.requestPairing(
                                                        hub = hub,
                                                        onVerificationCode = { sas ->
                                                            approvalSas = sas
                                                            pairingStatus = "Waiting for PC to approve ($sas)..."
                                                        },
                                                    )
                                                }
                                                    .onSuccess { paired ->
                                                        pairedIds = ConnektClient.transports.pairedHubIds()
                                                        approvalSas = null
                                                        pairingStatus = "Approved by ${hub.name} (${paired.hubId.take(10)})"
                                                        app.recordLog(LogDirection.SYSTEM, "pairing", "lan", pairingStatus!!)
                                                        onNotify("Paired with ${hub.name}")
                                                    }
                                                    .onFailure { err ->
                                                        approvalSas = null
                                                        pairingStatus = "Approval failed: ${err.message}"
                                                        app.recordLog(LogDirection.ERROR, "pairing", "lan", err.message ?: "Approval failed")
                                                        onNotify(err.message ?: "Approval failed")
                                                    }
                                                pairingBusy = false
                                            }
                                        },
                                    )
                                }
                            }
                        }
                    }
                }

                pairingStatus?.let { statusText ->
                    Spacer(Modifier.height(10.dp))
                    Text(statusText, style = ConnektType.monoXs, color = c.text2)
                }

                if (pairedIds.isNotEmpty()) {
                    Spacer(Modifier.height(10.dp))
                    Divider()
                    Spacer(Modifier.height(8.dp))
                    FieldLabel("Paired Hubs")
                    Spacer(Modifier.height(6.dp))
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        pairedIds.forEach { hubId ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text(
                                    text = hubId.take(16) + "...",
                                    style = ConnektType.monoXs,
                                    color = c.text2,
                                    modifier = Modifier.weight(1f),
                                )
                                TextAction(
                                    text = "Forget",
                                    onClick = {
                                        ConnektClient.transports.forgetHub(hubId)
                                        pairedIds = ConnektClient.transports.pairedHubIds()
                                        pairingStatus = "Forgot Hub ${hubId.take(10)}"
                                        onNotify("Forgot Hub")
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        // 2. Focused Node Interaction Card (Request / Send / Subscribe)
        item {
            AppCard(contentPadding = PaddingValues(16.dp)) {
                val targetPeer = otherPeers.firstOrNull { it.peerId == selectedTarget }
                val targetIcon = when {
                    selectedTarget == Target.PC -> Icons.Monitor
                    targetPeer != null -> platformIcon(targetPeer.platform)
                    else -> null
                }
                val targetSubtitle = when {
                    isBroadcast -> "Broadcast to every online peer"
                    selectedTarget == Target.PC -> "PC Hub \u00B7 pc"
                    targetPeer != null -> formatPlatformDevice(targetPeer.platform, targetPeer.model)
                    else -> selectedTarget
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
                            enabled = !busy && connected != null && targetAvailable && !isBroadcast,
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                busy = true
                                scope.launch {
                                    val body = if (reqChannel == "device_info") "" else payloadText
                                    val res = app.hubRequest(selectedTarget, reqChannel, body)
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
                            enabled = !busy && connected != null && targetAvailable && payloadText.isNotBlank(),
                            modifier = Modifier.fillMaxWidth(),
                            onClick = {
                                busy = true
                                scope.launch {
                                    val ok = app.hubSend(selectedTarget, sendChannel, payloadText)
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
                                is ConnectionState.Connecting -> "Connecting to PC Hub..."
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
                                        ConnektClient.transports.connectLan(url)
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
                                        ConnektClient.transports.disconnectLan()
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
