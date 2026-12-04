package com.adbcom.demo.ui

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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
import com.adbcom.demo.BuildConfig
import com.adbcom.demo.DemoApp
import com.adbcom.demo.LogDirection
import com.adbcom.demo.TrafficPulse
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.PeerInfo
import kotlinx.coroutines.launch
import java.util.Locale

private val TopoStageShape = RoundedCornerShape(12.dp)
private val TopoNodeShape = RoundedCornerShape(10.dp)
private val TopoPillShape = RoundedCornerShape(4.dp)

private const val DOT = " \u00B7 "

private data class TopoPeerNode(
    val peerId: String,
    val title: String,
    val device: String,
    val linksLabel: String,
    val isSelf: Boolean,
    val dualLink: Boolean,
    val transportWire: String,
)

@Composable
fun TopologyCard(
    app: DemoApp,
    state: ConnectionState,
    peers: List<PeerInfo>,
    pulses: List<TrafficPulse>,
    onNotify: (String) -> Unit,
    onSelectPeer: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val scope = rememberCoroutineScope()
    var pinging by remember { mutableStateOf(false) }
    var lastPingMs by remember { mutableStateOf<Double?>(null) }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    val connected = state as? ConnectionState.Connected
    val links = connected?.allTransports.orEmpty()
    val activeWire = connected?.activeTransport?.wireName
    val selfDual = links.size > 1

    // Drive smooth 60fps animation only while a pulse is active.
    val hasActivePulse = pulses.any { nowMs - it.createdAtMs < 2_200L }
    LaunchedEffect(pulses, hasActivePulse) {
        if (!hasActivePulse) return@LaunchedEffect
        while (true) {
            withFrameNanos {
                nowMs = System.currentTimeMillis()
            }
            if (pulses.none { nowMs - it.createdAtMs < 2_200L }) break
        }
    }

    val selfPeer = peers.firstOrNull { it.peerId == Adbcom.peerId }
    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    val visibleOthers = otherPeers.take(3)
    val extraCount = (otherPeers.size - visibleOthers.size).coerceAtLeast(0)

    val peerNodes = buildList {
        add(
            TopoPeerNode(
                peerId = Adbcom.peerId,
                title = BuildConfig.DEMO_NAME,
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
        visibleOthers.forEach { p ->
            val pLinks = p.transports.ifEmpty { listOf(p.activeTransport) }
            add(
                TopoPeerNode(
                    peerId = p.peerId,
                    title = shortAppLabel(p.appName.ifBlank { p.packageName }),
                    device = shortDeviceLabel(p.model),
                    linksLabel = transportLabel(p.activeTransport.wireName) + if (pLinks.size > 1) " + LAN" else "",
                    isSelf = false,
                    dualLink = pLinks.size > 1,
                    transportWire = p.activeTransport.wireName,
                ),
            )
        }
    }

    val latestPulse = pulses.lastOrNull { nowMs - it.createdAtMs < 2_200L }

    // Dynamic stage height so every peer card has comfortable breathing room and zero clipping.
    val rowHeight = 46.dp
    val rowGap = 8.dp
    val padV = 12.dp
    val peerColumnHeight = rowHeight * peerNodes.size + rowGap * (peerNodes.size - 1).coerceAtLeast(0)
    val stageHeight = (peerColumnHeight + padV * 2).coerceAtLeast(156.dp)

    val hubWidth = 86.dp
    val curveGap = 46.dp
    val padH = 10.dp

    AppCard {
        CardHeader(
            title = "Live topology",
            subtitle = if (lastPingMs != null) {
                String.format(Locale.US, "Ping %.1f ms${DOT}Tap a peer to call", lastPingMs)
            } else {
                "Hub links & packet flow${DOT}Tap a peer to call"
            },
            trailing = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (extraCount > 0) Tag("+$extraCount")
                    Chip(
                        label = if (pinging) "..." else "Ping",
                        icon = Icons.ArrowLeftRight,
                        selected = pinging,
                        small = true,
                        onClick = {
                            if (pinging || connected == null) return@Chip
                            pinging = true
                            scope.launch {
                                val t0 = System.nanoTime()
                                try {
                                    val resp = Adbcom.channel("echo").request(
                                        text = "ping from ${BuildConfig.DEMO_NAME}",
                                        to = Target.PC,
                                        timeoutMs = 4_000L,
                                    )
                                    val rtt = (System.nanoTime() - t0) / 1_000_000.0
                                    lastPingMs = rtt
                                    app.recordLog(
                                        LogDirection.OUT_REQ,
                                        "echo",
                                        Target.PC,
                                        String.format(Locale.US, "topology ping %.1f ms -> %s", rtt, resp.text.take(80)),
                                        resp.size,
                                    )
                                } catch (t: Throwable) {
                                    app.recordLog(LogDirection.ERROR, "echo", Target.PC, "ping failed: ${t.message}")
                                    onNotify(t.message ?: "Ping failed")
                                } finally {
                                    pinging = false
                                }
                            }
                        },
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

                    val isNodeHot = pulses.any { p ->
                        val age = nowMs - p.createdAtMs
                        age in 0L..1_600L && (
                            node.isSelf ||
                                p.peer == node.peerId ||
                                p.peer == Target.ALL
                            )
                    }
                    val edgeColor = when {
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
                        style = Stroke(width = if (isNodeHot) hotStroke else baseStroke),
                    )

                    if (node.dualLink && connected != null) {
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

                    // Peer left port dot.
                    drawCircle(
                        color = if (connected != null) c.success else c.text3,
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
                val selfPt = targets.firstOrNull()?.second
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
                            if (p.peer == Target.ALL) {
                                targets.drop(1).forEach { (_, otherPt) -> drawDot(hubPort, otherPt, age - 260f) }
                            } else if (p.peer != Target.PC) {
                                targets.firstOrNull { it.first.peerId == p.peer }?.second?.let { otherPt ->
                                    drawDot(hubPort, otherPt, age - 260f)
                                }
                            }
                        } else {
                            if (p.peer != Target.PC) {
                                targets.firstOrNull { it.first.peerId == p.peer }?.second?.let { otherPt ->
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
                // PC Hub anchor card.
                Column(
                    modifier = Modifier
                        .width(hubWidth)
                        .clip(TopoNodeShape)
                        .background(c.surface)
                        .border(1.dp, if (connected != null) c.borderStrong else c.border, TopoNodeShape)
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
                            style = AdbComType.label.copy(fontSize = 11.5.sp, lineHeight = 14.sp),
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
                        style = AdbComType.monoXs.copy(fontSize = 9.5.sp, lineHeight = 12.sp),
                        color = c.text3,
                        maxLines = 1,
                    )
                    if (activeWire != null) {
                        Tag(transportLabel(activeWire), Tone.Success)
                    }
                }

                // Middle curve lane (with opaque active channel pill at top when traffic flows).
                Box(
                    modifier = Modifier
                        .width(curveGap)
                        .height(peerColumnHeight),
                    contentAlignment = Alignment.TopCenter,
                ) {
                    if (latestPulse != null) {
                        Box(
                            modifier = Modifier
                                .padding(top = 2.dp)
                                .clip(TopoPillShape)
                                .background(c.bg)
                                .padding(1.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .height(16.dp)
                                    .clip(TopoPillShape)
                                    .background(c.accentSubtle)
                                    .border(1.dp, c.accent.copy(alpha = 0.45f), TopoPillShape)
                                    .padding(horizontal = 4.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = latestPulse.channel,
                                    style = AdbComType.monoXs.copy(fontSize = 9.sp, lineHeight = 11.sp),
                                    color = c.accentText,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }

                // Right column: stacked peer cards with clear primary app name + secondary device/link.
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(rowGap),
                ) {
                    peerNodes.forEach { node ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(rowHeight)
                                .clip(TopoNodeShape)
                                .background(c.surface)
                                .border(
                                    width = if (node.isSelf) 1.5.dp else 1.dp,
                                    color = if (node.isSelf) c.accent else c.border,
                                    shape = TopoNodeShape,
                                )
                                .clickable(enabled = !node.isSelf) { onSelectPeer(node.peerId) }
                                .padding(horizontal = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            LcIcon(
                                id = Icons.Smartphone,
                                tint = if (node.isSelf) c.accentText else c.text2,
                                size = 14.dp,
                            )
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(1.dp),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Text(
                                        text = node.title,
                                        style = AdbComType.label.copy(
                                            fontSize = 12.sp,
                                            lineHeight = 15.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        ),
                                        color = c.text1,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.weight(1f, fill = false),
                                    )
                                    if (node.isSelf) {
                                        Tag("You")
                                    }
                                }
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    LcIcon(transportIcon(node.transportWire), tint = c.text3, size = 10.dp)
                                    Text(
                                        text = "${node.device}$DOT${node.linksLabel}",
                                        style = AdbComType.monoXs.copy(fontSize = 10.sp, lineHeight = 13.sp),
                                        color = c.text3,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                            if (!node.isSelf) {
                                LcIcon(Icons.ChevronRight, tint = c.text3, size = 14.dp)
                            }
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
            if (latestPulse != null && latestPulse.sizeBytes > 0) {
                Spacer(Modifier.weight(1f))
                Text(
                    text = "${latestPulse.channel}$DOT${DemoApp.formatBytes(latestPulse.sizeBytes)}",
                    style = AdbComType.monoXs.copy(fontSize = 10.sp),
                    color = c.accentText,
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun LegendItem(dotColor: Color, label: String) {
    val c = AdbComTheme.colors
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        StatusDot(color = dotColor, size = 6.dp)
        Text(
            text = label,
            style = AdbComType.caption.copy(fontSize = 11.sp, lineHeight = 14.sp),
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
    name.removePrefix("AdbCom ").removePrefix("Adbcom ").ifBlank { name }

private fun shortDeviceLabel(model: String): String {
    val m = model.trim()
    if (m.isEmpty()) return "Android"
    if (m.startsWith("sdk_gphone", ignoreCase = true) || m.startsWith("emulator", ignoreCase = true)) {
        return "Emulator"
    }
    return m
}
