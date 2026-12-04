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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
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

private data class TopoPeerNode(
    val peerId: String,
    val title: String,
    val subtitle: String,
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
    val visibleOthers = otherPeers.take(2)
    val extraCount = (otherPeers.size - visibleOthers.size).coerceAtLeast(0)

    val bottomNodes = buildList {
        add(
            TopoPeerNode(
                peerId = Adbcom.peerId,
                title = BuildConfig.DEMO_NAME,
                subtitle = if (connected != null) {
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
                    subtitle = transportLabel(p.activeTransport.wireName) + if (pLinks.size > 1) " + LAN" else "",
                    isSelf = false,
                    dualLink = pLinks.size > 1,
                    transportWire = p.activeTransport.wireName,
                ),
            )
        }
    }

    val latestPulse = pulses.lastOrNull { nowMs - it.createdAtMs < 2_200L }

    AppCard {
        CardHeader(
            title = "Live topology",
            subtitle = if (lastPingMs != null) {
                String.format(Locale.US, "PC Hub ping %.1f ms", lastPingMs)
            } else {
                "Real-time hub links and packet flow."
            },
            trailing = {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (extraCount > 0) Tag("+$extraCount peers")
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
                .height(216.dp)
                .clip(TopoStageShape)
                .background(c.bg)
                .border(1.dp, c.borderSubtle, TopoStageShape),
        ) {
            // Architectural dot grid, curved links, and animated packet pulses.
            Canvas(modifier = Modifier.fillMaxSize()) {
                val dotStep = 16.dp.toPx()
                val dotRadius = 1.dp.toPx()
                var gx = dotStep
                while (gx < size.width) {
                    var gy = dotStep
                    while (gy < size.height) {
                        drawCircle(color = c.border, radius = dotRadius, center = Offset(gx, gy))
                        gy += dotStep
                    }
                    gx += dotStep
                }

                val hubBottom = Offset(size.width / 2f, 68.dp.toPx())
                val nodeTopY = size.height - 74.dp.toPx()
                val padX = 12.dp.toPx()
                val gapX = 8.dp.toPx()
                val count = bottomNodes.size
                val slotW = (size.width - padX * 2f - gapX * (count - 1)) / count.toFloat()

                val dashEffect = PathEffect.dashPathEffect(floatArrayOf(6f, 6f), 0f)
                val baseStroke = 1.5.dp.toPx()
                val hotStroke = 2.dp.toPx()

                val targets = bottomNodes.mapIndexed { idx, node ->
                    val cx = if (count == 1) {
                        size.width / 2f
                    } else {
                        padX + idx * (slotW + gapX) + slotW / 2f
                    }
                    node to Offset(cx, nodeTopY)
                }

                targets.forEach { (node, dstPt) ->
                    val ctrlY = (hubBottom.y + dstPt.y) / 2f
                    val p1 = Offset(hubBottom.x, ctrlY)
                    val p2 = Offset(dstPt.x, ctrlY)

                    val isNodeHot = pulses.any { p ->
                        val age = nowMs - p.createdAtMs
                        age in 0L..1_500L && (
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
                        moveTo(hubBottom.x, hubBottom.y)
                        cubicTo(p1.x, p1.y, p2.x, p2.y, dstPt.x, dstPt.y)
                    }
                    drawPath(
                        path = path,
                        color = edgeColor,
                        style = Stroke(width = if (isNodeHot) hotStroke else baseStroke),
                    )

                    if (node.dualLink && connected != null) {
                        val off = 9.dp.toPx()
                        val standbyPath = Path().apply {
                            moveTo(hubBottom.x + off, hubBottom.y)
                            cubicTo(p1.x + off, p1.y, p2.x + off, p2.y, dstPt.x + off, dstPt.y)
                        }
                        drawPath(
                            path = standbyPath,
                            color = c.text3.copy(alpha = 0.5f),
                            style = Stroke(width = 1.1.dp.toPx(), pathEffect = dashEffect),
                        )
                    }

                    // Endpoint port dots.
                    drawCircle(
                        color = if (connected != null) c.success else c.text3,
                        radius = 3.dp.toPx(),
                        center = dstPt,
                    )
                }

                // Hub bottom port dot.
                drawCircle(
                    color = if (connected != null) c.success else c.warning,
                    radius = 3.5.dp.toPx(),
                    center = hubBottom,
                )

                // Render active packet pulses along cubic curves.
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
                        val ctrlY = (from.y + to.y) / 2f
                        val pt = evalCubic(from, Offset(from.x, ctrlY), Offset(to.x, ctrlY), to, t)
                        val alpha = if (raw > 0.85f) (1f - raw) / 0.15f else 1f
                        drawCircle(color = color.copy(alpha = alpha * 0.28f), radius = 7.dp.toPx(), center = pt)
                        drawCircle(color = color.copy(alpha = alpha), radius = 3.5.dp.toPx(), center = pt)
                    }

                    if (selfPt != null) {
                        if (isOut) {
                            drawDot(selfPt, hubBottom, age)
                            if (p.peer == Target.ALL) {
                                targets.drop(1).forEach { (_, otherPt) -> drawDot(hubBottom, otherPt, age - 260f) }
                            } else if (p.peer != Target.PC) {
                                targets.firstOrNull { it.first.peerId == p.peer }?.second?.let { otherPt ->
                                    drawDot(hubBottom, otherPt, age - 260f)
                                }
                            }
                        } else {
                            if (p.peer != Target.PC) {
                                targets.firstOrNull { it.first.peerId == p.peer }?.second?.let { otherPt ->
                                    drawDot(otherPt, hubBottom, age)
                                }
                                drawDot(hubBottom, selfPt, age - 260f)
                            } else {
                                drawDot(hubBottom, selfPt, age)
                            }
                        }
                    }
                }
            }

            // Top PC Hub node.
            Box(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 12.dp),
            ) {
                Row(
                    modifier = Modifier
                        .clip(TopoNodeShape)
                        .background(c.surface)
                        .border(1.dp, if (connected != null) c.borderStrong else c.border, TopoNodeShape)
                        .padding(horizontal = 12.dp, vertical = 9.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    LcIcon(Icons.Monitor, tint = if (connected != null) c.text1 else c.text3, size = 18.dp)
                    Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Text("PC Hub", style = AdbComType.label, color = c.text1)
                            StatusDot(
                                color = when (state) {
                                    is ConnectionState.Connected -> c.success
                                    is ConnectionState.Connecting -> c.warning
                                    is ConnectionState.Disconnected -> c.danger
                                },
                                size = 7.dp,
                                pulse = state is ConnectionState.Connecting,
                            )
                        }
                        Text(
                            text = if (connected != null) {
                                "${peers.size} peer${if (peers.size == 1) "" else "s"} online"
                            } else {
                                "Waiting for daemon"
                            },
                            style = AdbComType.monoXs,
                            color = c.text3,
                        )
                    }
                    if (activeWire != null) {
                        Tag(transportLabel(activeWire), Tone.Success)
                    }
                }
            }

            // Ephemeral channel badge during active traffic.
            if (latestPulse != null) {
                Box(
                    modifier = Modifier
                        .align(Alignment.Center)
                        .padding(top = 2.dp),
                ) {
                    val label = if (latestPulse.sizeBytes > 0) {
                        "${latestPulse.channel} - ${DemoApp.formatBytes(latestPulse.sizeBytes)}"
                    } else {
                        latestPulse.channel
                    }
                    Box(
                        modifier = Modifier
                            .height(18.dp)
                            .clip(RoundedCornerShape(4.dp))
                            .background(c.accentSubtle)
                            .border(1.dp, c.accent.copy(alpha = 0.4f), RoundedCornerShape(4.dp))
                            .padding(horizontal = 6.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(text = label, style = AdbComType.monoXs, color = c.accentText, maxLines = 1)
                    }
                }
            }

            // Bottom row of peer nodes.
            Row(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .padding(start = 12.dp, end = 12.dp, bottom = 12.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
            ) {
                bottomNodes.forEach { node ->
                    val borderColor = if (node.isSelf) c.accent else c.border
                    val bgColor = if (node.isSelf) c.surface else c.surface
                    Column(
                        modifier = Modifier
                            .weight(1f)
                            .clip(TopoNodeShape)
                            .background(bgColor)
                            .border(if (node.isSelf) 1.5.dp else 1.dp, borderColor, TopoNodeShape)
                            .clickable(enabled = !node.isSelf) { onSelectPeer(node.peerId) }
                            .padding(horizontal = 10.dp, vertical = 9.dp),
                        verticalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            LcIcon(
                                id = Icons.Smartphone,
                                tint = if (node.isSelf) c.accentText else c.text2,
                                size = 14.dp,
                            )
                            Text(
                                text = node.title,
                                style = AdbComType.label.copy(fontSize = AdbComType.bodySm.fontSize),
                                color = c.text1,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            LcIcon(transportIcon(node.transportWire), tint = c.text3, size = 11.dp)
                            Text(
                                text = if (node.isSelf) "${node.subtitle} (you)" else node.subtitle,
                                style = AdbComType.monoXs,
                                color = c.text3,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }
        }

        Spacer(Modifier.height(10.dp))
        // Compact legend row.
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            LegendItem(dotColor = c.accent, label = "Outbound")
            LegendItem(dotColor = c.success, label = "Inbound")
            if (selfDual) {
                LegendItem(dotColor = c.text3, label = "Dashed: LAN standby")
            }
            Spacer(Modifier.weight(1f))
            if (selfPeer != null) {
                Text("Tap peer to call", style = AdbComType.caption, color = c.text3)
            }
        }
    }
}

@Composable
private fun LegendItem(dotColor: Color, label: String) {
    val c = AdbComTheme.colors
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        StatusDot(color = dotColor, size = 6.dp)
        Text(text = label, style = AdbComType.caption, color = c.text3)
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
