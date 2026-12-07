package dev.mobra.connekt.demo.ui

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.mobra.connekt.demo.BuildConfig
import dev.mobra.connekt.demo.DemoApp
import dev.mobra.connekt.demo.LogDirection
import dev.mobra.connekt.demo.TrafficPulse
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.PeerInfo
import kotlinx.coroutines.launch
import java.util.Locale

private val TopoStageShape = RoundedCornerShape(12.dp)
private val TopoNodeShape = RoundedCornerShape(10.dp)

private const val DOT = " \u00B7 "

private data class TopoPeerNode(
    val peerId: String,
    val title: String,
    val platform: String,
    val device: String,
    val linksLabel: String,
    val isSelf: Boolean,
    val dualLink: Boolean,
    val transportWire: String,
    val leavingAtMs: Long? = null,
    val enteringAtMs: Long? = null,
)

@Composable
fun TopologyCard(
    app: DemoApp,
    state: ConnectionState,
    peers: List<PeerInfo>,
    pulses: List<TrafficPulse>,
    selectedTarget: String = Target.PC,
    onNotify: (String) -> Unit,
    onSelectPeer: (String) -> Unit,
) {
    val c = ConnektTheme.colors
    val scope = rememberCoroutineScope()
    var pinging by remember { mutableStateOf(false) }
    var lastPingMs by remember { mutableStateOf<Double?>(null) }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    val connected = state as? ConnectionState.Connected
    val links = connected?.allTransports.orEmpty()
    val activeWire = connected?.activeTransport?.wireName
    val selfDual = links.size > 1

    val enteringAt = remember { mutableStateMapOf<String, Long>() }
    val leavingMap = remember { mutableStateMapOf<String, Pair<TopoPeerNode, Long>>() }
    var seenPeers by remember { mutableStateOf<Map<String, TopoPeerNode>>(emptyMap()) }
    var initializedPeers by remember { mutableStateOf(false) }

    val selfPeer = peers.firstOrNull { it.peerId == ConnektClient.peerId }
    val otherPeers = peers.filter { it.peerId != ConnektClient.peerId }

    val liveOtherNodes = otherPeers.map { p ->
        val pLinks = p.transports.ifEmpty { listOf(p.activeTransport) }
        TopoPeerNode(
            peerId = p.peerId,
            title = app.displayNameFor(p.peerId, p.appName.ifBlank { p.packageName }),
            platform = p.platform,
            device = shortDeviceLabel(p.model),
            linksLabel = transportLabel(p.activeTransport.wireName) + if (pLinks.size > 1) " + LAN" else "",
            isSelf = false,
            dualLink = pLinks.size > 1,
            transportWire = p.activeTransport.wireName,
        )
    }

    // Detect peers joining or disconnecting (e.g. app killed / unplugged) to trigger visual transitions.
    LaunchedEffect(peers) {
        val t = System.currentTimeMillis()
        nowMs = t
        val nextMap = liveOtherNodes.associateBy { it.peerId }
        if (initializedPeers) {
            nextMap.keys.filter { it !in seenPeers.keys }.forEach { joinedId ->
                leavingMap.remove(joinedId)
                enteringAt[joinedId] = t
            }
            seenPeers.forEach { (oldId, oldNode) ->
                if (oldId !in nextMap.keys) {
                    enteringAt.remove(oldId)
                    leavingMap[oldId] = oldNode to t
                }
            }
        } else if (peers.isNotEmpty()) {
            initializedPeers = true
        }
        seenPeers = nextMap
    }

    val hasActiveAnim = pulses.any { nowMs - it.createdAtMs < 2_200L } ||
        enteringAt.values.any { nowMs - it < 1_100L } ||
        leavingMap.values.any { nowMs - it.second < 900L }

    LaunchedEffect(pulses, enteringAt.size, leavingMap.size, hasActiveAnim) {
        if (!hasActiveAnim) return@LaunchedEffect
        while (true) {
            withFrameNanos {
                val t = System.currentTimeMillis()
                nowMs = t
                enteringAt.entries.removeAll { t - it.value >= 1_100L }
                leavingMap.entries.removeAll { t - it.value.second >= 900L }
            }
            val stillRunning = pulses.any { nowMs - it.createdAtMs < 2_200L } ||
                enteringAt.isNotEmpty() ||
                leavingMap.isNotEmpty()
            if (!stillRunning) break
        }
    }

    val visibleOthers = buildList {
        liveOtherNodes.take(3).forEach { n ->
            add(n.copy(enteringAtMs = enteringAt[n.peerId]))
        }
        leavingMap.forEach { (id, pair) ->
            if (none { it.peerId == id } && size < 4) {
                add(pair.first.copy(leavingAtMs = pair.second))
            }
        }
    }
    val extraCount = (otherPeers.size - liveOtherNodes.take(3).size).coerceAtLeast(0)

    val peerNodes = buildList {
        add(
            TopoPeerNode(
                peerId = ConnektClient.peerId,
                title = app.myName.value,
                platform = "android",
                device = shortDeviceLabel(selfPeer?.model.orEmpty().ifBlank { android.os.Build.MODEL }),
                linksLabel = if (connected != null) {
                    if (selfDual) "USB + LAN" else transportLabel(activeWire ?: "adb")
                } else {
                    "Offline"
                },
                isSelf = true,
                dualLink = selfDual,
                transportWire = activeWire ?: "adb",
            ),
        )
        addAll(visibleOthers)
    }.sortedWith(compareBy<TopoPeerNode> { it.title.lowercase(Locale.ROOT) }.thenBy { it.peerId })

    val latestPulse = pulses.lastOrNull { nowMs - it.createdAtMs < 2_200L }

    // Smooth animated stage height when peers join or leave.
    val rowHeight = 52.dp
    val rowGap = 8.dp
    val padV = 12.dp
    val peerColumnHeight = rowHeight * peerNodes.size + rowGap * (peerNodes.size - 1).coerceAtLeast(0)
    val targetStageHeight = (peerColumnHeight + padV * 2).coerceAtLeast(156.dp)
    val stageHeight by animateDpAsState(targetValue = targetStageHeight, animationSpec = tween(240), label = "topoHeight")

    val hubWidth = 86.dp
    val curveGap = 34.dp
    val padH = 10.dp

    AppCard {
        CardHeader(
            title = "Live topology",
            subtitle = "Tap any node (or All *) to interact below",
            trailing = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (extraCount > 0) Tag("+$extraCount")
                    Chip(
                        label = "All *",
                        icon = Icons.Radio,
                        selected = selectedTarget == Target.ALL,
                        small = true,
                        onClick = { onSelectPeer(Target.ALL) },
                    )
                }
            },
        )
        Spacer(Modifier.height(12.dp))

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(stageHeight)
                .clip(TopoStageShape)
                .background(c.bg)
                .border(1.dp, c.borderSubtle, TopoStageShape),
        ) {
            // Architectural dot grid, horizontal cubic curves, and animated packet pulses.
            Canvas(modifier = Modifier.fillMaxSize()) {
                val dotStep = 14.dp.toPx()
                val dotRadius = 0.9.dp.toPx()
                var gx = dotStep
                while (gx < size.width) {
                    var gy = dotStep
                    while (gy < size.height) {
                        drawCircle(color = c.border, radius = dotRadius, center = Offset(gx, gy))
                        gy += dotStep
                    }
                    gx += dotStep
                }

                val hubRightX = (padH + hubWidth).toPx()
                val hubCenterY = size.height / 2f
                val peerLeftX = (padH + hubWidth + curveGap).toPx()
                val topOffset = ((size.height - peerColumnHeight.toPx()) / 2f).coerceAtLeast(padV.toPx())
                val rowH = rowHeight.toPx()
                val gapH = rowGap.toPx()

                val hubPort = Offset(hubRightX, hubCenterY)
                val dashEffect = PathEffect.dashPathEffect(floatArrayOf(5f, 5f), 0f)
                val baseStroke = 1.4.dp.toPx()
                val hotStroke = 1.9.dp.toPx()

                val targets = peerNodes.mapIndexed { idx, node ->
                    val cy = topOffset + idx * (rowH + gapH) + rowH / 2f
                    node to Offset(peerLeftX, cy)
                }

                targets.forEach { (node, dstPt) ->
                    val ctrlDx = (dstPt.x - hubPort.x) * 0.52f
                    val p1 = Offset(hubPort.x + ctrlDx, hubPort.y)
                    val p2 = Offset(dstPt.x - ctrlDx, dstPt.y)

                    val leaveAge = node.leavingAtMs?.let { (nowMs - it).toFloat() / 900f }?.coerceIn(0f, 1f)
                    val enterAge = node.enteringAtMs?.let { (nowMs - it).toFloat() / 1_100f }?.coerceIn(0f, 1f)

                    val isNodeHot = leaveAge == null && pulses.any { p ->
                        val age = nowMs - p.createdAtMs
                        age in 0L..1_600L && (
                            node.isSelf ||
                                p.peer == node.peerId ||
                                p.peer == Target.ALL ||
                                Target.ALL in p.peers ||
                                node.peerId in p.peers
                            )
                    }
                    val edgeColor = when {
                        leaveAge != null -> c.danger.copy(alpha = 1f - leaveAge)
                        enterAge != null -> c.success
                        connected == null -> c.border
                        isNodeHot -> c.accent
                        else -> c.borderStrong
                    }

                    val path = Path().apply {
                        moveTo(hubPort.x, hubPort.y)
                        cubicTo(p1.x, p1.y, p2.x, p2.y, dstPt.x, dstPt.y)
                    }
                    drawPath(
                        path = path,
                        color = edgeColor,
                        style = Stroke(
                            width = if (isNodeHot || enterAge != null) hotStroke else baseStroke,
                            pathEffect = if (leaveAge != null) dashEffect else null,
                        ),
                    )

                    if (leaveAge == null && node.dualLink && connected != null) {
                        val offY = 6.dp.toPx()
                        val standbyPath = Path().apply {
                            moveTo(hubPort.x, hubPort.y + offY)
                            cubicTo(p1.x, p1.y + offY, p2.x, p2.y + offY, dstPt.x, dstPt.y + offY)
                        }
                        drawPath(
                            path = standbyPath,
                            color = c.text3.copy(alpha = 0.55f),
                            style = Stroke(width = 1.1.dp.toPx(), pathEffect = dashEffect),
                        )
                    }

                    // Arrival / disconnect ripple ring on the peer port.
                    if (enterAge != null) {
                        drawCircle(
                            color = c.success.copy(alpha = (1f - enterAge) * 0.85f),
                            radius = (3.dp + 12.dp * enterAge).toPx(),
                            center = dstPt,
                            style = Stroke(width = 1.5.dp.toPx()),
                        )
                    } else if (leaveAge != null) {
                        drawCircle(
                            color = c.danger.copy(alpha = (1f - leaveAge) * 0.85f),
                            radius = (3.dp + 12.dp * leaveAge).toPx(),
                            center = dstPt,
                            style = Stroke(width = 1.5.dp.toPx()),
                        )
                    }

                    // Peer left port dot.
                    drawCircle(
                        color = when {
                            leaveAge != null -> c.danger.copy(alpha = 1f - leaveAge)
                            connected != null -> c.success
                            else -> c.text3
                        },
                        radius = 2.8.dp.toPx(),
                        center = dstPt,
                    )
                }

                // Hub right port dot.
                drawCircle(
                    color = if (connected != null) c.success else c.warning,
                    radius = 3.2.dp.toPx(),
                    center = hubPort,
                )

                // Render active packet pulses along horizontal cubic curves.
                val selfPt = targets.firstOrNull { it.first.isSelf }?.second
                val otherTargets = targets.filterNot { it.first.isSelf }
                val durMs = 680f
                pulses.forEach { p ->
                    val age = (nowMs - p.createdAtMs).toFloat()
                    if (age < 0f || age > durMs + 340f) return@forEach
                    val isOut = p.direction == LogDirection.OUT_DATA || p.direction == LogDirection.OUT_REQ
                    val color = if (isOut) c.accent else c.success

                    fun drawDot(from: Offset, to: Offset, localAge: Float) {
                        if (localAge < 0f || localAge > durMs) return
                        val raw = (localAge / durMs).coerceIn(0f, 1f)
                        val t = if (raw < 0.5f) 2f * raw * raw else 1f - (-2f * raw + 2f) * (-2f * raw + 2f) / 2f
                        val ctrlDx = (to.x - from.x) * 0.52f
                        val pt = evalCubic(from, Offset(from.x + ctrlDx, from.y), Offset(to.x - ctrlDx, to.y), to, t)
                        val alpha = if (raw > 0.85f) (1f - raw) / 0.15f else 1f
                        drawCircle(color = color.copy(alpha = alpha * 0.28f), radius = 6.5.dp.toPx(), center = pt)
                        drawCircle(color = color.copy(alpha = alpha), radius = 3.2.dp.toPx(), center = pt)
                    }

                    if (selfPt != null) {
                        if (isOut) {
                            drawDot(selfPt, hubPort, age)
                            if (p.peers.isNotEmpty()) {
                                if (Target.ALL in p.peers) {
                                    otherTargets.forEach { (_, otherPt) -> drawDot(hubPort, otherPt, age - 260f) }
                                } else {
                                    otherTargets.forEach { (node, otherPt) ->
                                        if (node.peerId in p.peers) {
                                            drawDot(hubPort, otherPt, age - 260f)
                                        }
                                    }
                                }
                            } else if (p.peer == Target.ALL) {
                                otherTargets.forEach { (_, otherPt) -> drawDot(hubPort, otherPt, age - 260f) }
                            } else if (p.peer != Target.PC) {
                                otherTargets.firstOrNull { it.first.peerId == p.peer }?.second?.let { otherPt ->
                                    drawDot(hubPort, otherPt, age - 260f)
                                }
                            }
                        } else {
                            if (p.peer != Target.PC) {
                                otherTargets.firstOrNull { it.first.peerId == p.peer }?.second?.let { otherPt ->
                                    drawDot(otherPt, hubPort, age)
                                }
                                drawDot(hubPort, selfPt, age - 260f)
                            } else {
                                drawDot(hubPort, selfPt, age)
                            }
                        }
                    }
                }
            }

            // Left: compact PC Hub node. Right: vertically stacked full-detail peer cards.
            Row(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(horizontal = padH, vertical = padV),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                // PC Hub anchor card (tappable to target PC).
                val pcSelected = selectedTarget == Target.PC
                Column(
                    modifier = Modifier
                        .width(hubWidth)
                        .clip(TopoNodeShape)
                        .background(if (pcSelected) c.accentSubtle else c.surface)
                        .border(
                            width = if (pcSelected) 1.5.dp else 1.dp,
                            color = if (pcSelected) c.accent else if (connected != null) c.borderStrong else c.border,
                            shape = TopoNodeShape,
                        )
                        .clickable { onSelectPeer(Target.PC) }
                        .padding(horizontal = 8.dp, vertical = 10.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(28.dp)
                            .clip(RoundedCornerShape(7.dp))
                            .background(c.surface2),
                        contentAlignment = Alignment.Center,
                    ) {
                        LcIcon(Icons.Monitor, tint = if (connected != null) c.text1 else c.text3, size = 15.dp)
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text(
                            text = "PC Hub",
                            style = ConnektType.label.copy(fontSize = 11.5.sp, lineHeight = 14.sp),
                            color = c.text1,
                            maxLines = 1,
                        )
                        StatusDot(
                            color = when (state) {
                                is ConnectionState.Connected -> c.success
                                is ConnectionState.Connecting -> c.warning
                                is ConnectionState.Disconnected -> c.danger
                            },
                            size = 6.dp,
                            pulse = state is ConnectionState.Connecting,
                        )
                    }
                    Text(
                        text = if (connected != null) "${peers.size} online" else "Offline",
                        style = ConnektType.monoXs.copy(fontSize = 9.5.sp, lineHeight = 12.sp),
                        color = c.text3,
                        maxLines = 1,
                    )
                    if (activeWire != null) {
                        Row(
                            modifier = Modifier
                                .clip(RoundedCornerShape(5.dp))
                                .background(c.successBg)
                                .border(0.75.dp, c.success.copy(alpha = 0.35f), RoundedCornerShape(5.dp))
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(3.dp),
                        ) {
                            LcIcon(transportIcon(activeWire), tint = c.success, size = 11.dp)
                            Text(
                                text = transportLabel(activeWire),
                                style = ConnektType.tag,
                                color = c.success,
                                maxLines = 1,
                            )
                        }
                    }
                }

                // Middle curve lane (kept clear so Bezier links and packet pulses read cleanly).
                Spacer(Modifier.width(curveGap))

                // Right column: stacked peer cards with clear primary app name + secondary device/link.
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(rowGap),
                ) {
                    peerNodes.forEach { node ->
                        val leaveFrac = node.leavingAtMs?.let { ((nowMs - it).toFloat() / 900f).coerceIn(0f, 1f) }
                        val isLeaving = leaveFrac != null
                        val isEntering = node.enteringAtMs != null && !isLeaving
                        val cardAlpha = if (leaveFrac != null) (1f - leaveFrac).coerceIn(0.05f, 1f) else 1f
                        val isSelected = !node.isSelf && selectedTarget == node.peerId
                        val cardBorder = when {
                            isLeaving -> c.danger
                            isEntering -> c.success
                            isSelected -> c.accent
                            node.isSelf -> c.borderStrong
                            else -> c.border
                        }
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(rowHeight)
                                .alpha(cardAlpha)
                                .clip(TopoNodeShape)
                                .background(if (isSelected) c.accentSubtle else c.surface)
                                .border(
                                    width = if (isSelected || isEntering || isLeaving) 1.5.dp else 1.dp,
                                    color = cardBorder,
                                    shape = TopoNodeShape,
                                )
                                .clickable(enabled = !node.isSelf && !isLeaving) { onSelectPeer(node.peerId) },
                        ) {
                            Row(
                                modifier = Modifier
                                    .fillMaxSize()
                                    .padding(horizontal = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                LcIcon(
                                    id = platformIcon(node.platform),
                                    tint = when {
                                        isLeaving -> c.danger
                                        isEntering -> c.success
                                        node.isSelf -> c.accentText
                                        else -> c.text2
                                    },
                                    size = 15.dp,
                                )
                                Column(
                                    modifier = Modifier.weight(1f),
                                    verticalArrangement = Arrangement.spacedBy(2.dp),
                                ) {
                                    Row(
                                        modifier = Modifier.padding(end = if (node.dualLink) 42.dp else 24.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                                    ) {
                                        Text(
                                            text = node.title,
                                            style = ConnektType.label.copy(
                                                fontSize = 12.5.sp,
                                                lineHeight = 16.sp,
                                                fontWeight = FontWeight.SemiBold,
                                            ),
                                            color = c.text1,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f, fill = false),
                                        )
                                        when {
                                            isLeaving -> Tag("Offline", Tone.Danger)
                                            isEntering -> Tag("Joined", Tone.Success)
                                        }
                                    }
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                                    ) {
                                        Text(
                                            text = if (connected == null && node.isSelf) "${node.device}${DOT}Offline" else node.device,
                                            style = ConnektType.monoXs.copy(fontSize = 10.sp, lineHeight = 13.sp),
                                            color = c.text3,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f, fill = false),
                                        )
                                        if (node.isSelf && !isLeaving && !isEntering) {
                                            Tag("You")
                                        }
                                    }
                                }
                                if (!node.isSelf && !isLeaving) {
                                    LcIcon(
                                        Icons.ChevronRight,
                                        tint = c.text3,
                                        size = 13.dp,
                                        modifier = Modifier.align(Alignment.Bottom).padding(bottom = 6.dp),
                                    )
                                }
                            }
                            // Prominent green USB / Wi-Fi badge pinned in top-right corner of the node.
                            TransportCornerBadge(
                                activeWire = node.transportWire,
                                dualLink = node.dualLink,
                                online = connected != null && !isLeaving,
                                modifier = Modifier
                                    .align(Alignment.TopEnd)
                                    .padding(top = 5.dp, end = 6.dp),
                            )
                        }
                    }
                }
            }
        }

        Spacer(Modifier.height(10.dp))
        // Clean single-line legend (never wraps).
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            LegendItem(dotColor = c.accent, label = "Outbound")
            LegendItem(dotColor = c.success, label = "Inbound")
            if (selfDual) {
                LegendItem(dotColor = c.text3, label = "Dashed: LAN")
            }
            if (latestPulse != null) {
                Spacer(Modifier.weight(1f))
                val trafficText = if (latestPulse.sizeBytes > 0) {
                    "${latestPulse.channel}$DOT${DemoApp.formatBytes(latestPulse.sizeBytes)}"
                } else {
                    latestPulse.channel
                }
                Text(
                    text = trafficText,
                    style = ConnektType.monoXs.copy(fontSize = 10.sp),
                    color = c.accentText,
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun TransportCornerBadge(
    activeWire: String,
    dualLink: Boolean,
    online: Boolean,
    modifier: Modifier = Modifier,
) {
    val c = ConnektTheme.colors
    val fg = if (online) c.success else c.text3
    val bg = if (online) c.successBg else c.surface2
    val border = if (online) c.success.copy(alpha = 0.4f) else c.border
    val shape = RoundedCornerShape(6.dp)
    Row(
        modifier = modifier
            .clip(shape)
            .background(bg)
            .border(0.75.dp, border, shape)
            .padding(horizontal = 5.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (dualLink) {
            LcIcon(
                id = Icons.Usb,
                tint = if (activeWire == "adb" || activeWire == "usbmux") fg else fg.copy(alpha = 0.65f),
                size = 12.dp,
            )
            LcIcon(
                id = Icons.Wifi,
                tint = if (activeWire == "lan") fg else fg.copy(alpha = 0.65f),
                size = 12.dp,
            )
        } else {
            LcIcon(
                id = transportIcon(activeWire),
                tint = fg,
                size = 12.dp,
            )
        }
    }
}

@Composable
private fun LegendItem(dotColor: Color, label: String) {
    val c = ConnektTheme.colors
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        StatusDot(color = dotColor, size = 6.dp)
        Text(
            text = label,
            style = ConnektType.caption.copy(fontSize = 11.sp, lineHeight = 14.sp),
            color = c.text3,
            maxLines = 1,
        )
    }
}

private fun evalCubic(p0: Offset, p1: Offset, p2: Offset, p3: Offset, t: Float): Offset {
    val mt = 1f - t
    val mt2 = mt * mt
    val t2 = t * t
    return Offset(
        x = mt2 * mt * p0.x + 3f * mt2 * t * p1.x + 3f * mt * t2 * p2.x + t2 * t * p3.x,
        y = mt2 * mt * p0.y + 3f * mt2 * t * p1.y + 3f * mt * t2 * p2.y + t2 * t * p3.y,
    )
}

private fun shortAppLabel(name: String): String =
    name.removePrefix("Connekt ").removePrefix("Connekt ").ifBlank { name }

private fun shortDeviceLabel(model: String): String {
    val m = model.trim()
    if (m.isEmpty()) return "Android"
    if (m.startsWith("sdk_gphone", ignoreCase = true) || m.startsWith("emulator", ignoreCase = true)) {
        return "Emulator"
    }
    return m
}
