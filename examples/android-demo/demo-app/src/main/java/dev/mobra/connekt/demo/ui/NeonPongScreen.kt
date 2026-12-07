package dev.mobra.connekt.demo.ui

import android.content.Context
import android.graphics.Paint
import android.graphics.Typeface
import android.os.Build
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.mobra.connekt.demo.DemoApp
import dev.mobra.connekt.demo.PongSnapshot
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.protocol.ConnectionState
import java.util.Locale
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin
import kotlin.random.Random

private val PongPalette = listOf(
    Color(0xFFFF5A1F),
    Color(0xFF38BDF8),
    Color(0xFF4ADE80),
    Color(0xFFC084FC),
    Color(0xFFFACC15),
)

private val PongEdgeNames = listOf("TOP", "BOT", "LEFT", "RIGHT")
private const val PONG_INSET = 0.046f
private const val PONG_BALL_R = 0.017f

private data class PongFxParticle(
    var x: Float,
    var y: Float,
    var vx: Float,
    var vy: Float,
    var life: Float,
    val color: Color,
    val size: Float,
)

private data class PongFxRing(
    val x: Float,
    val y: Float,
    var r: Float,
    val maxR: Float,
    var life: Float,
    val color: Color,
)

private data class PongFxPopup(
    val x: Float,
    var y: Float,
    val text: String,
    val color: Color,
    var life: Float,
)

private class SmoothedBall {
    var x: Float = 0.5f
    var y: Float = 0.5f
    var vx: Float = 0f
    var vy: Float = 0f
    var hot: Float = 0f
    var colorIdx: Int = 0
    var serveTimer: Float = 0.5f
    var serveAngle: Float = 1.57f
    var lastServerSeq: Long = -1L
    val trail: ArrayDeque<Pair<Float, Float>> = ArrayDeque(18)
}

private fun triggerPongHaptic(context: Context, kind: String) {
    runCatching {
        val vib: Vibrator? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (context.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        }
        if (vib == null || !vib.hasVibrator()) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val effect = when (kind) {
                "goal" -> VibrationEffect.createWaveform(longArrayOf(0, 45, 30, 75), intArrayOf(0, 230, 0, 255), -1)
                "smash" -> VibrationEffect.createWaveform(longArrayOf(0, 28, 22, 44), intArrayOf(0, 210, 0, 250), -1)
                "surge" -> VibrationEffect.createOneShot(18L, 145)
                else -> VibrationEffect.createOneShot(14L, 120)
            }
            vib.vibrate(effect)
        } else {
            @Suppress("DEPRECATION")
            vib.vibrate(if (kind == "goal" || kind == "smash") 45L else 16L)
        }
    }
}

@Composable
fun NeonPongScreen(
    app: DemoApp,
    connectionState: ConnectionState,
    snapshot: PongSnapshot,
    onBack: () -> Unit,
) {
    val c = ConnektTheme.colors
    val context = LocalContext.current
    val myPeerId = ConnektClient.peerId

    var frameTick by remember { mutableLongStateOf(0L) }
    val smoothedPads = remember { LinkedHashMap<String, Float>() }
    val smoothedBall = remember { SmoothedBall() }
    val wallFlash = remember { FloatArray(4) }
    val particles = remember { ArrayList<PongFxParticle>() }
    val rings = remember { ArrayList<PongFxRing>() }
    val popups = remember { ArrayList<PongFxPopup>() }
    var shake by remember { mutableFloatStateOf(0f) }
    var lastSeqHandled by remember { mutableLongStateOf(0L) }

    // Local direct-touch slider state for zero-latency paddle response
    var localPadPos by remember { mutableFloatStateOf(0.5f) }
    var trackActive by remember { mutableStateOf(false) }

    // Consume server events -> sparks, rings, wall flash, popups, haptics
    LaunchedEffect(snapshot.seq) {
        if (snapshot.seq <= lastSeqHandled) return@LaunchedEffect
        lastSeqHandled = snapshot.seq
        for (ev in snapshot.events) {
            val col = when (ev.kind) {
                "smash" -> Color(0xFFFACC15)
                "wall" -> Color(0xFF94A3B8)
                else -> PongPalette[ev.colorIdx.mod(PongPalette.size)]
            }
            if (ev.kind == "wall" && ev.colorIdx in 0..3) {
                wallFlash[ev.colorIdx] = 1f
            }
            val count = when (ev.kind) {
                "goal" -> 26
                "smash" -> 22
                "hit" -> 12
                else -> 6
            }
            repeat(count) {
                val a = Random.nextFloat() * (2f * PI.toFloat())
                val sp = (0.12f + Random.nextFloat() * 0.42f) * if (ev.kind == "goal" || ev.kind == "smash") 1.35f else 0.85f
                particles.add(
                    PongFxParticle(
                        x = ev.x,
                        y = ev.y,
                        vx = cos(a) * sp,
                        vy = sin(a) * sp,
                        life = 1f,
                        color = if (ev.kind == "smash" && Random.nextFloat() < 0.35f) Color(0xFFFF5A1F) else col,
                        size = (if (ev.kind == "goal" || ev.kind == "smash") 3.2f else 2.2f) + Random.nextFloat() * 2.4f,
                    ),
                )
            }
            if (ev.kind != "wall") {
                rings.add(
                    PongFxRing(
                        x = ev.x,
                        y = ev.y,
                        r = 0.02f,
                        maxR = when (ev.kind) {
                            "goal" -> 0.28f
                            "smash" -> 0.22f
                            else -> 0.12f
                        },
                        life = 1f,
                        color = col,
                    ),
                )
            }
            when (ev.kind) {
                "goal" -> {
                    shake = (shake + 0.95f).coerceAtMost(1.2f)
                    popups.add(PongFxPopup(0.5f, 0.42f, "GOAL +1!", col, 1.25f))
                }
                "smash" -> {
                    shake = (shake + 0.55f).coerceAtMost(1.0f)
                    popups.add(PongFxPopup(ev.x, ev.y.coerceIn(0.14f, 0.86f), "SMASH!", Color(0xFFFACC15), 1.1f))
                }
                "hit" -> shake = (shake + 0.16f).coerceAtMost(0.6f)
            }
            if (ev.targetPeerId == myPeerId) {
                triggerPongHaptic(context, ev.kind)
            }
        }
    }

    // 60/120fps dead-reckoned ball + smooth paddles + FX loop
    val latestSnapshot by rememberUpdatedState(snapshot)
    LaunchedEffect(Unit) {
        var lastNs = 0L
        while (true) {
            withFrameNanos { ns ->
                val dt = if (lastNs == 0L) 0.016f else ((ns - lastNs) / 1_000_000_000f).coerceIn(0.001f, 0.05f)
                lastNs = ns
                val snap = latestSnapshot

                // Smooth paddles
                val liveIds = HashSet<String>()
                val alphaPad = (1f - kotlin.math.exp(-32f * dt)).coerceIn(0.25f, 1f)
                for (p in snap.paddles) {
                    liveIds.add(p.peerId)
                    val cur = smoothedPads[p.peerId] ?: p.pos
                    smoothedPads[p.peerId] = cur + (p.pos - cur) * alphaPad
                }
                smoothedPads.keys.retainAll(liveIds)

                // Dead-reckon ball at full display refresh rate!
                val srvBall = snap.ball
                val sb = smoothedBall
                if (sb.lastServerSeq != snap.seq) {
                    sb.lastServerSeq = snap.seq
                    sb.vx = srvBall.vx
                    sb.vy = srvBall.vy
                    sb.hot = srvBall.hot
                    sb.colorIdx = srvBall.colorIdx
                    sb.serveTimer = srvBall.serveTimer
                    sb.serveAngle = srvBall.serveAngle
                    val err = hypot(srvBall.x - sb.x, srvBall.y - sb.y)
                    if (srvBall.serveTimer > 0.02f || err > 0.14f) {
                        sb.x = srvBall.x
                        sb.y = srvBall.y
                        if (srvBall.serveTimer > 0.02f) sb.trail.clear()
                    } else {
                        sb.x += (srvBall.x - sb.x) * 0.45f
                        sb.y += (srvBall.y - sb.y) * 0.45f
                    }
                }
                if (sb.serveTimer <= 0.01f && snap.mode != "countdown" && snap.mode != "over") {
                    sb.x = (sb.x + sb.vx * dt).coerceIn(0.012f, 0.988f)
                    sb.y = (sb.y + sb.vy * dt).coerceIn(0.012f, 0.988f)
                    sb.trail.addLast(sb.x to sb.y)
                    while (sb.trail.size > 16) sb.trail.removeFirst()
                }

                // Decay FX
                shake = (shake - dt * 3.8f).coerceAtLeast(0f)
                for (k in 0..3) wallFlash[k] = (wallFlash[k] - dt * 3.5f).coerceAtLeast(0f)
                var i = particles.size - 1
                while (i >= 0) {
                    val pt = particles[i]
                    pt.x += pt.vx * dt
                    pt.y += pt.vy * dt
                    val damp = kotlin.math.exp(-2.5f * dt)
                    pt.vx *= damp
                    pt.vy *= damp
                    pt.life -= dt * 2.2f
                    if (pt.life <= 0f) particles.removeAt(i)
                    i--
                }
                var rIdx = rings.size - 1
                while (rIdx >= 0) {
                    val rg = rings[rIdx]
                    rg.life -= dt * 2.6f
                    rg.r = 0.02f + (rg.maxR - 0.02f) * (1f - rg.life)
                    if (rg.life <= 0f) rings.removeAt(rIdx)
                    rIdx--
                }
                var pIdx = popups.size - 1
                while (pIdx >= 0) {
                    val pp = popups[pIdx]
                    pp.y -= dt * 0.07f
                    pp.life -= dt * 1.4f
                    if (pp.life <= 0f) popups.removeAt(pIdx)
                    pIdx--
                }
                frameTick = ns
            }
        }
    }

    val activeWire = (connectionState as? ConnectionState.Connected)?.activeTransport?.wireName ?: "off"
    val myPad = snapshot.paddles.firstOrNull { it.peerId == myPeerId }
    val myColor = myPad?.let { PongPalette[it.colorIdx.mod(PongPalette.size)] } ?: Color(0xFF38BDF8)
    val myEdge = myPad?.edge ?: 1
    val myEdgeLabel = PongEdgeNames.getOrElse(myEdge) { "WALL" }
    val ranked = snapshot.paddles.sortedWith(compareByDescending<dev.mobra.connekt.demo.PongPaddle> { it.score }.thenBy { it.edge })

    val rallyPaint = remember {
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            textAlign = Paint.Align.CENTER
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
        }
    }
    val namePaint = remember {
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = android.graphics.Color.parseColor("#E4E4EA")
            typeface = Typeface.create(Typeface.SANS_SERIF, Typeface.BOLD)
        }
    }
    val popupPaint = remember {
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            textAlign = Paint.Align.CENTER
            typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        // Unified Apps header
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = "<- Apps",
                style = ConnektType.label,
                color = c.text2,
                modifier = Modifier
                    .clip(RoundedCornerShape(8.dp))
                    .background(c.surface2)
                    .clickable(onClick = onBack)
                    .padding(horizontal = 10.dp, vertical = 6.dp),
            )
            Text("/  Neon Pong", style = ConnektType.heading, color = c.text1)
            Spacer(Modifier.weight(1f))
            if (snapshot.rttMs > 0.1) {
                Tag("${String.format(Locale.US, "%.0f", snapshot.rttMs)}ms", Tone.Success)
            }
            Tag(transportLabel(activeWire), if (activeWire == "off") Tone.Danger else Tone.Success)
        }

        // Compact live wall defenders scoreboard + First to 7 Match button
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier
                    .weight(1f)
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (ranked.isEmpty()) {
                    Tag("Waiting for PC Hub court...", Tone.Warning)
                } else {
                    ranked.forEach { pl ->
                        val col = PongPalette[pl.colorIdx.mod(PongPalette.size)]
                        val isMe = pl.peerId == myPeerId
                        val edgeTxt = PongEdgeNames.getOrElse(pl.edge) { "W" }
                        Row(
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(c.surface)
                                .border(
                                    width = if (isMe) 1.2.dp else 1.dp,
                                    color = if (isMe) col.copy(alpha = 0.8f) else c.border,
                                    shape = RoundedCornerShape(8.dp),
                                )
                                .padding(horizontal = 9.dp, vertical = 5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(col),
                            )
                            Text(pl.name, style = ConnektType.caption, color = c.text1)
                            Text(edgeTxt, style = ConnektType.monoXs, color = c.text3)
                            Text(
                                "${pl.score}",
                                style = ConnektType.mono.copy(fontWeight = FontWeight.SemiBold),
                                color = c.text1,
                            )
                        }
                    }
                }
            }
            val matchActive = snapshot.mode == "play" || snapshot.mode == "countdown"
            SecondaryButton(
                text = if (matchActive) "End" else "7pt Match",
                onClick = { app.sendPongCtl(if (matchActive) "free" else "start") },
                size = ButtonSize.Md,
            )
        }

        // 1:1 Neon Obsidian Pong Court Canvas
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            contentAlignment = Alignment.Center,
        ) {
            Box(
                modifier = Modifier
                    .aspectRatio(1f)
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color(0xFF09090D))
                    .border(1.2.dp, c.borderStrong, RoundedCornerShape(14.dp)),
            ) {
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val tick = frameTick
                    val side = size.minDimension
                    val sx = if (shake > 0f) (Random.nextFloat() - 0.5f) * shake * 10.dp.toPx() else 0f
                    val sy = if (shake > 0f) (Random.nextFloat() - 0.5f) * shake * 10.dp.toPx() else 0f
                    val tSec = (tick % 60_000_000_000L) / 1_000_000_000f

                    // Ambient court glow
                    val glowCol = if (smoothedBall.hot > 0.6f) Color(0x18FACC15) else Color(0x16C084FC)
                    drawRect(
                        brush = Brush.radialGradient(
                            colors = listOf(glowCol, Color.Transparent),
                            center = Offset(side / 2f + sx, side / 2f + sy),
                            radius = side * 0.65f,
                        ),
                    )

                    // Center ring + dashed crosshairs
                    drawCircle(
                        color = Color(0x12FFFFFF),
                        radius = side * 0.16f,
                        center = Offset(side / 2f + sx, side / 2f + sy),
                        style = Stroke(width = 1.2.dp.toPx()),
                    )
                    val crossDash = PathEffect.dashPathEffect(floatArrayOf(10f, 12f), 0f)
                    drawLine(
                        color = Color(0x10FFFFFF),
                        start = Offset(side * 0.08f + sx, side * 0.5f + sy),
                        end = Offset(side * 0.92f + sx, side * 0.5f + sy),
                        strokeWidth = 1.dp.toPx(),
                        pathEffect = crossDash,
                    )
                    drawLine(
                        color = Color(0x10FFFFFF),
                        start = Offset(side * 0.5f + sx, side * 0.08f + sy),
                        end = Offset(side * 0.5f + sx, side * 0.92f + sy),
                        strokeWidth = 1.dp.toPx(),
                        pathEffect = crossDash,
                    )

                    // Center Rally watermark
                    if (snapshot.rally > 0) {
                        rallyPaint.textSize = side * 0.18f
                        rallyPaint.color = if (snapshot.rally >= 8) {
                            android.graphics.Color.argb(38, 250, 204, 21)
                        } else {
                            android.graphics.Color.argb(20, 255, 255, 255)
                        }
                        val label = String.format(Locale.US, "%02d", snapshot.rally)
                        drawContext.canvas.nativeCanvas.drawText(
                            label,
                            side * 0.5f + sx,
                            side * 0.5f + sy + side * 0.06f,
                            rallyPaint,
                        )
                    }

                    // 4 Edges: Active goal rail or solid glowing barrier
                    val edgeMap = arrayOfNulls<dev.mobra.connekt.demo.PongPaddle>(4)
                    for (pl in snapshot.paddles) {
                        if (pl.edge in 0..3) edgeMap[pl.edge] = pl
                    }
                    val segs = arrayOf(
                        floatArrayOf(0.05f, 0.014f, 0.95f, 0.014f),
                        floatArrayOf(0.05f, 0.986f, 0.95f, 0.986f),
                        floatArrayOf(0.014f, 0.05f, 0.014f, 0.95f),
                        floatArrayOf(0.986f, 0.05f, 0.986f, 0.95f),
                    )
                    val goalDash = PathEffect.dashPathEffect(floatArrayOf(12f, 12f), 0f)
                    for (e in 0..3) {
                        val s = segs[e]
                        val pl = edgeMap[e]
                        val p0 = Offset(s[0] * side + sx, s[1] * side + sy)
                        val p1 = Offset(s[2] * side + sx, s[3] * side + sy)
                        if (pl != null) {
                            val col = PongPalette[pl.colorIdx.mod(PongPalette.size)]
                            val isMe = pl.peerId == myPeerId
                            drawLine(
                                color = col.copy(alpha = if (isMe) 0.55f else 0.32f),
                                start = p0,
                                end = p1,
                                strokeWidth = (if (isMe) 2.4f else 1.6f).dp.toPx(),
                                pathEffect = goalDash,
                            )
                        } else {
                            val fl = wallFlash[e]
                            drawLine(
                                color = Color(0xFF94A3B8).copy(alpha = (0.34f + fl * 0.64f).coerceIn(0f, 1f)),
                                start = p0,
                                end = p1,
                                strokeWidth = (2.6f + fl * 2.5f).dp.toPx(),
                                cap = StrokeCap.Round,
                            )
                        }
                    }

                    // Shockwave rings
                    for (rg in rings) {
                        drawCircle(
                            color = rg.color.copy(alpha = (rg.life * 0.78f).coerceIn(0f, 1f)),
                            radius = rg.r * side,
                            center = Offset(rg.x * side + sx, rg.y * side + sy),
                            style = Stroke(width = (2.4f * rg.life).dp.toPx()),
                        )
                    }

                    // Active Paddles
                    namePaint.textSize = 10.sp.toPx()
                    for (pl in snapshot.paddles) {
                        val isMe = pl.peerId == myPeerId
                        val rawPos = if (isMe && trackActive) localPadPos else (smoothedPads[pl.peerId] ?: pl.pos)
                        val pos = rawPos.coerceIn(0.06f + pl.halfLen, 0.94f - pl.halfLen)
                        val col = if (pl.smashGlow > 0.02f) Color(0xFFFACC15) else PongPalette[pl.colorIdx.mod(PongPalette.size)]
                        val isVert = pl.edge >= 2
                        val thick = 0.018f * side
                        val len = pl.halfLen * 2f * side
                        val cx = (if (pl.edge == 2) PONG_INSET else if (pl.edge == 3) 1f - PONG_INSET else pos) * side + sx
                        val cy = (if (pl.edge == 0) PONG_INSET else if (pl.edge == 1) 1f - PONG_INSET else pos) * side + sy

                        // Glow halo behind paddle
                        drawCircle(
                            brush = Brush.radialGradient(
                                colors = listOf(col.copy(alpha = if (pl.smashGlow > 0.02f) 0.58f else 0.30f), Color.Transparent),
                                center = Offset(cx, cy),
                                radius = len * 0.72f,
                            ),
                            radius = len * 0.72f,
                            center = Offset(cx, cy),
                        )

                        val rx = if (isVert) cx - thick / 2f else cx - len / 2f
                        val ry = if (isVert) cy - len / 2f else cy - thick / 2f
                        val rw = if (isVert) thick else len
                        val rh = if (isVert) len else thick
                        drawRoundRect(
                            color = col,
                            topLeft = Offset(rx, ry),
                            size = Size(rw, rh),
                            cornerRadius = CornerRadius(thick / 2f, thick / 2f),
                        )
                        drawRoundRect(
                            color = Color.White.copy(alpha = if (pl.smashGlow > 0.02f) 0.92f else 0.65f),
                            topLeft = Offset(
                                rx + if (isVert) thick * 0.28f else 6.dp.toPx(),
                                ry + if (isVert) 6.dp.toPx() else thick * 0.28f,
                            ),
                            size = Size(
                                (rw - if (isVert) thick * 0.56f else 12.dp.toPx()).coerceAtLeast(2f),
                                (rh - if (isVert) 12.dp.toPx() else thick * 0.56f).coerceAtLeast(2f),
                            ),
                            cornerRadius = CornerRadius(3.dp.toPx(), 3.dp.toPx()),
                        )

                        // Nameplate next to paddle
                        val labelText = if (isMe) "${pl.name} (YOU)" else pl.name
                        when (pl.edge) {
                            0 -> {
                                namePaint.textAlign = Paint.Align.CENTER
                                drawContext.canvas.nativeCanvas.drawText(labelText, cx, cy + thick + 12.dp.toPx(), namePaint)
                            }
                            1 -> {
                                namePaint.textAlign = Paint.Align.CENTER
                                drawContext.canvas.nativeCanvas.drawText(labelText, cx, cy - thick - 6.dp.toPx(), namePaint)
                            }
                            2 -> {
                                namePaint.textAlign = Paint.Align.LEFT
                                drawContext.canvas.nativeCanvas.drawText(labelText, cx + thick + 5.dp.toPx(), cy + 3.dp.toPx(), namePaint)
                            }
                            else -> {
                                namePaint.textAlign = Paint.Align.RIGHT
                                drawContext.canvas.nativeCanvas.drawText(labelText, cx - thick - 5.dp.toPx(), cy + 3.dp.toPx(), namePaint)
                            }
                        }
                    }

                    // Flying Neon Ball (60/120fps dead-reckoned) + serve guide arrow + comet tail
                    val sb = smoothedBall
                    val bx = sb.x * side + sx
                    val by = sb.y * side + sy
                    val br = PONG_BALL_R * side
                    val bCol = if (sb.hot > 0.7f) Color(0xFFFACC15) else PongPalette[sb.colorIdx.mod(PongPalette.size)]

                    if (sb.serveTimer > 0.02f && snapshot.mode != "over") {
                        val pulse = (0.55f + sin(tSec * 15f) * 0.35f).coerceIn(0.2f, 0.95f)
                        val ax = bx + cos(sb.serveAngle) * side * 0.11f
                        val ay = by + sin(sb.serveAngle) * side * 0.11f
                        drawLine(
                            color = Color.White.copy(alpha = pulse),
                            start = Offset(bx, by),
                            end = Offset(ax, ay),
                            strokeWidth = 2.dp.toPx(),
                            pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 8f), 0f),
                        )
                    }

                    if (sb.trail.size > 1) {
                        for (idx in 1 until sb.trail.size) {
                            val frac = idx.toFloat() / sb.trail.size
                            val p0 = sb.trail[idx - 1]
                            val p1 = sb.trail[idx]
                            drawLine(
                                color = bCol.copy(alpha = frac * 0.74f),
                                start = Offset(p0.first * side + sx, p0.second * side + sy),
                                end = Offset(p1.first * side + sx, p1.second * side + sy),
                                strokeWidth = (br * 1.6f * frac).coerceAtLeast(2f),
                                cap = StrokeCap.Round,
                            )
                        }
                    }

                    drawCircle(
                        brush = Brush.radialGradient(
                            colors = listOf(bCol.copy(alpha = 0.85f), Color.Transparent),
                            center = Offset(bx, by),
                            radius = br * 3.0f,
                        ),
                        radius = br * 3.0f,
                        center = Offset(bx, by),
                    )
                    drawCircle(bCol, radius = br, center = Offset(bx, by))
                    drawCircle(Color.White, radius = br * 0.58f, center = Offset(bx, by))

                    // Sparks
                    for (pt in particles) {
                        drawCircle(
                            color = pt.color.copy(alpha = pt.life.coerceIn(0f, 1f)),
                            radius = (pt.size * pt.life).dp.toPx(),
                            center = Offset(pt.x * side + sx, pt.y * side + sy),
                        )
                    }

                    // Popups
                    popupPaint.textSize = 13.sp.toPx()
                    for (pp in popups) {
                        popupPaint.color = pp.color.copy(alpha = pp.life.coerceIn(0f, 1f)).toArgb()
                        drawContext.canvas.nativeCanvas.drawText(pp.text, pp.x * side + sx, pp.y * side + sy, popupPaint)
                    }
                }

                // Top-left rally pill inside canvas
                Row(
                    modifier = Modifier
                        .align(Alignment.TopStart)
                        .padding(10.dp)
                        .clip(RoundedCornerShape(99.dp))
                        .background(Color(0xB80E0E12))
                        .border(1.dp, Color(0x22FFFFFF), RoundedCornerShape(99.dp))
                        .padding(horizontal = 10.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("RALLY ${snapshot.rally}", style = ConnektType.monoXs, color = Color(0xFFF4F4F6))
                    Text("|", style = ConnektType.monoXs, color = Color(0x66FFFFFF))
                    Text("BEST ${snapshot.bestRally}", style = ConnektType.monoXs, color = Color(0xFFC084FC))
                }

                // Center countdown or champion banner
                if (snapshot.mode == "countdown" || snapshot.mode == "over") {
                    Box(
                        modifier = Modifier
                            .align(Alignment.Center)
                            .clip(RoundedCornerShape(14.dp))
                            .background(Color(0xDD0A0A0E))
                            .border(1.dp, Color(0xAAC084FC), RoundedCornerShape(14.dp))
                            .padding(horizontal = 24.dp, vertical = 14.dp),
                    ) {
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            Text(
                                text = if (snapshot.mode == "countdown") "${snapshot.countdown.coerceAtLeast(1)}" else snapshot.winner.ifBlank { "FINISH" },
                                style = ConnektType.display,
                                color = Color(0xFFF4F4F6),
                            )
                            Text(
                                text = if (snapshot.mode == "countdown") "DEFEND YOUR WALL" else "CHAMPION",
                                style = ConnektType.monoXs,
                                color = Color(0xFFC084FC),
                            )
                        }
                    }
                }
            }
        }

        // Bottom Dual Control Deck:
        // Left (~66% width) = Wide Neon Paddle Slider Track | Right (~34% width) = Circular SMASH Button
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(136.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            // LEFT: Direct-touch Neon Paddle Track
            Box(
                modifier = Modifier
                    .weight(1.9f)
                    .fillMaxHeight()
                    .clip(RoundedCornerShape(16.dp))
                    .background(c.surface)
                    .border(1.dp, if (trackActive) myColor.copy(alpha = 0.7f) else c.border, RoundedCornerShape(16.dp))
                    .pointerInput(Unit) {
                        var lastSendMs = 0L
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            val w = size.width.coerceAtLeast(1).toFloat()
                            val padMargin = w * 0.10f
                            val span = (w - padMargin * 2f).coerceAtLeast(1f)

                            fun applyX(x: Float, force: Boolean) {
                                val norm = ((x - padMargin) / span).coerceIn(0.06f, 0.94f)
                                localPadPos = norm
                                val now = SystemClock.elapsedRealtime()
                                if (force || now - lastSendMs >= 18L) {
                                    lastSendMs = now
                                    app.sendPongPad(norm)
                                }
                            }

                            trackActive = true
                            applyX(down.position.x, force = true)
                            while (true) {
                                val event = awaitPointerEvent()
                                val ch = event.changes.firstOrNull { it.id == down.id }
                                if (ch == null || !ch.pressed) {
                                    trackActive = false
                                    break
                                }
                                applyX(ch.position.x, force = false)
                            }
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val padX = size.width * 0.10f
                    val trackY = size.height * 0.56f
                    val trackW = size.width - padX * 2f
                    val railCol = if (c.isDark) Color(0xFF2B2B34) else Color(0xFFD8D8E2)

                    // Track rail background
                    drawRoundRect(
                        color = railCol,
                        topLeft = Offset(padX, trackY - 7.dp.toPx()),
                        size = Size(trackW, 14.dp.toPx()),
                        cornerRadius = CornerRadius(7.dp.toPx(), 7.dp.toPx()),
                    )

                    // Center tick + quarter ticks
                    for (q in 1..3) {
                        val tx = padX + trackW * (q / 4f)
                        drawLine(
                            color = if (c.isDark) Color(0x44FFFFFF) else Color(0x44000000),
                            start = Offset(tx, trackY - 14.dp.toPx()),
                            end = Offset(tx, trackY + 14.dp.toPx()),
                            strokeWidth = 1.dp.toPx(),
                        )
                    }

                    // Active thumb paddle indicator
                    val thumbPos = if (trackActive) localPadPos else (myPad?.pos ?: localPadPos)
                    val cx = padX + trackW * thumbPos.coerceIn(0.06f, 0.94f)
                    val knobW = (trackW * 0.24f).coerceIn(44.dp.toPx(), 76.dp.toPx())
                    val knobH = 34.dp.toPx()

                    drawCircle(
                        brush = Brush.radialGradient(
                            colors = listOf(myColor.copy(alpha = if (trackActive) 0.45f else 0.22f), Color.Transparent),
                            center = Offset(cx, trackY),
                            radius = knobW * 0.9f,
                        ),
                        radius = knobW * 0.9f,
                        center = Offset(cx, trackY),
                    )
                    drawRoundRect(
                        color = myColor,
                        topLeft = Offset(cx - knobW / 2f, trackY - knobH / 2f),
                        size = Size(knobW, knobH),
                        cornerRadius = CornerRadius(12.dp.toPx(), 12.dp.toPx()),
                    )
                    drawRoundRect(
                        color = Color.White.copy(alpha = 0.78f),
                        topLeft = Offset(cx - knobW * 0.26f, trackY - 3.dp.toPx()),
                        size = Size(knobW * 0.52f, 6.dp.toPx()),
                        cornerRadius = CornerRadius(3.dp.toPx(), 3.dp.toPx()),
                    )
                }

                val hint = if (myEdge >= 2) "$myEdgeLabel WALL  |  UP <-> DOWN" else "$myEdgeLabel WALL  |  <- SLIDE ->"
                Text(
                    text = hint,
                    style = ConnektType.monoXs,
                    color = c.text2,
                    modifier = Modifier
                        .align(Alignment.TopStart)
                        .padding(horizontal = 12.dp, vertical = 9.dp),
                )
            }

            // RIGHT: Circular SMASH Power Surge button
            val smashCd = myPad?.smashCd ?: 0f
            val smashReady = smashCd <= 0.02f
            val readyFrac = (1f - (smashCd / 1.05f)).coerceIn(0f, 1f)
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .clip(RoundedCornerShape(16.dp))
                    .background(c.surface)
                    .border(
                        width = 1.dp,
                        color = if (smashReady) c.accent.copy(alpha = 0.65f) else c.border,
                        shape = RoundedCornerShape(16.dp),
                    )
                    .clickable(enabled = smashReady) {
                        app.sendPongSmash()
                        triggerPongHaptic(context, "surge")
                    },
                contentAlignment = Alignment.Center,
            ) {
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val cx = size.width / 2f
                    val cy = size.height / 2f
                    val outerR = minOf(size.width, size.height) * 0.39f
                    val coreR = outerR * 0.82f
                    val trackCol = if (c.isDark) Color(0xFF2B2B33) else Color(0xFFD6D6DE)

                    drawCircle(
                        color = trackCol,
                        radius = outerR,
                        center = Offset(cx, cy),
                        style = Stroke(width = 3.5.dp.toPx()),
                    )
                    drawArc(
                        color = if (smashReady) Color(0xFFFACC15) else c.accent,
                        startAngle = -90f,
                        sweepAngle = 360f * readyFrac,
                        useCenter = false,
                        topLeft = Offset(cx - outerR, cy - outerR),
                        size = Size(outerR * 2f, outerR * 2f),
                        style = Stroke(width = 4.dp.toPx(), cap = StrokeCap.Round),
                    )
                    drawCircle(
                        color = if (smashReady) c.accent else (if (c.isDark) Color(0xFF26262E) else Color(0xFFE5E5EC)),
                        radius = coreR,
                        center = Offset(cx, cy),
                    )
                }
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(
                        text = if (smashReady) "SMASH" else "WAIT",
                        style = ConnektType.label.copy(fontWeight = FontWeight.Bold),
                        color = if (smashReady) c.onAccent else c.text3,
                    )
                    Text(
                        text = if (smashReady) "SURGE" else String.format(Locale.US, "%.1fs", smashCd),
                        style = ConnektType.monoXs.copy(fontSize = 9.sp),
                        color = (if (smashReady) c.onAccent else c.text3).copy(alpha = 0.8f),
                    )
                }
            }
        }
    }
}
