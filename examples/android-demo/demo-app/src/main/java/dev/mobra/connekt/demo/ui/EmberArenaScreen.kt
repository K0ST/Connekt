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
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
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
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.mobra.connekt.demo.ArenaSnapshot
import dev.mobra.connekt.demo.DemoApp
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.protocol.ConnectionState
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.util.Locale
import kotlin.math.PI
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.sin
import kotlin.random.Random

private val ArenaPalette = listOf(
    Color(0xFFFF5A1F),
    Color(0xFF38BDF8),
    Color(0xFF4ADE80),
    Color(0xFFC084FC),
    Color(0xFFFACC15),
    Color(0xFFFB7185),
)

private const val PUCK_RADIUS = 0.042f
private const val ORB_RADIUS = 0.021f

private data class FxParticle(
    var x: Float,
    var y: Float,
    var vx: Float,
    var vy: Float,
    var life: Float,
    val color: Color,
    val size: Float,
)

private data class FxRing(
    val x: Float,
    val y: Float,
    var r: Float,
    val maxR: Float,
    var life: Float,
    val color: Color,
)

private data class FxPopup(
    val x: Float,
    var y: Float,
    val text: String,
    val color: Color,
    var life: Float,
)

private data class SmoothedShip(
    var x: Float,
    var y: Float,
    var angle: Float,
    val trail: ArrayDeque<Pair<Float, Float>> = ArrayDeque(16),
)

private data class SmoothedBullet(
    var x: Float,
    var y: Float,
    var vx: Float,
    var vy: Float,
    val power: Float,
    val colorIdx: Int,
    var lastServerSeq: Long,
    val trail: ArrayDeque<Pair<Float, Float>> = ArrayDeque(14),
)

private fun triggerArenaHaptic(context: Context, kind: String) {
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
                "blast" -> VibrationEffect.createWaveform(longArrayOf(0, 45, 32, 70), intArrayOf(0, 235, 0, 255), -1)
                "bhit" -> VibrationEffect.createOneShot(36L, 210)
                "cannon" -> VibrationEffect.createWaveform(longArrayOf(0, 32, 22, 42), intArrayOf(0, 210, 0, 245), -1)
                "shot" -> VibrationEffect.createOneShot(14L, 125)
                "charge_low" -> VibrationEffect.createOneShot(16L, 95)
                "charge_mid" -> VibrationEffect.createOneShot(24L, 165)
                "charge_max" -> VibrationEffect.createWaveform(longArrayOf(0, 24, 24, 38), intArrayOf(0, 200, 0, 255), -1)
                "charge_hum" -> VibrationEffect.createOneShot(12L, 130)
                "hit" -> VibrationEffect.createOneShot(28L, 170)
                else -> VibrationEffect.createOneShot(12L, 110)
            }
            vib.vibrate(effect)
        } else {
            @Suppress("DEPRECATION")
            val ms = when (kind) {
                "blast", "cannon", "charge_max" -> 50L
                "bhit", "hit", "charge_mid" -> 30L
                else -> 14L
            }
            vib.vibrate(ms)
        }
    }
}

@Composable
fun EmberArenaScreen(
    app: DemoApp,
    connectionState: ConnectionState,
    snapshot: ArenaSnapshot,
    onBack: () -> Unit,
) {
    val c = ConnektTheme.colors
    val context = LocalContext.current
    val myPeerId = ConnektClient.peerId
    val scope = rememberCoroutineScope()

    var frameTick by remember { mutableLongStateOf(0L) }
    val smoothed = remember { LinkedHashMap<String, SmoothedShip>() }
    val smoothedBullets = remember { LinkedHashMap<Int, SmoothedBullet>() }
    val particles = remember { ArrayList<FxParticle>() }
    val rings = remember { ArrayList<FxRing>() }
    val popups = remember { ArrayList<FxPopup>() }
    var shake by remember { mutableFloatStateOf(0f) }
    var lastSeqHandled by remember { mutableLongStateOf(0L) }

    // Left virtual joystick state (normalized -1..1)
    var joyVx by remember { mutableFloatStateOf(0f) }
    var joyVy by remember { mutableFloatStateOf(0f) }
    var joyActive by remember { mutableStateOf(false) }

    // Right Fire / Hold Charge state
    var firePressed by remember { mutableStateOf(false) }
    var localCharge by remember { mutableFloatStateOf(0f) }

    // Ensure velocity & charge reset cleanly if the user navigates away.
    DisposableEffect(Unit) {
        onDispose {
            app.sendArenaVel(0f, 0f)
            app.sendArenaCharge(0f)
        }
    }

    // Consume server events -> particles, shockwaves, floating popups, combat haptics
    LaunchedEffect(snapshot.seq) {
        if (snapshot.seq <= lastSeqHandled) return@LaunchedEffect
        lastSeqHandled = snapshot.seq
        for (ev in snapshot.events) {
            val col = when {
                ev.kind == "orb" && ev.value >= 3 -> Color(0xFFFACC15)
                ev.kind == "blast" || ev.kind == "cannon" -> Color(0xFFFACC15)
                else -> ArenaPalette[ev.colorIdx.mod(ArenaPalette.size)]
            }
            val count = when (ev.kind) {
                "blast" -> 26
                "cannon" -> 16
                "bhit" -> 14
                "shot" -> 6
                else -> 12
            }
            repeat(count) {
                val a = Random.nextFloat() * (2f * PI.toFloat())
                val sp = (0.14f + Random.nextFloat() * 0.44f) * when (ev.kind) {
                    "blast" -> 1.38f
                    "shot" -> 0.55f
                    else -> 1f
                }
                particles.add(
                    FxParticle(
                        x = ev.x,
                        y = ev.y,
                        vx = cos(a) * sp,
                        vy = sin(a) * sp,
                        life = 1f,
                        color = if (ev.kind == "blast" && Random.nextFloat() < 0.45f) Color(0xFFFF5A1F) else col,
                        size = (if (ev.kind == "blast") 3.2f else 2.2f) + Random.nextFloat() * 2.8f,
                    ),
                )
            }
            if (ev.kind != "shot") {
                rings.add(
                    FxRing(
                        x = ev.x,
                        y = ev.y,
                        r = PUCK_RADIUS * 0.6f,
                        maxR = when (ev.kind) {
                            "blast" -> 0.27f
                            "cannon" -> 0.16f
                            "bhit" -> 0.13f
                            else -> 0.14f
                        },
                        life = 1f,
                        color = col,
                    ),
                )
            }
            if (ev.kind == "blast") {
                shake = (shake + 0.95f).coerceAtMost(1.2f)
            } else if (ev.kind == "bhit" || ev.kind == "cannon" || ev.kind == "hit") {
                shake = (shake + 0.35f).coerceAtMost(1.0f)
            }
            when (ev.kind) {
                "orb" -> popups.add(FxPopup(ev.x, ev.y - 0.03f, "+${ev.value}", col, 1f))
                "bhit" -> popups.add(FxPopup(ev.x, ev.y - 0.04f, "HIT +${ev.value}", col, 1.05f))
                "blast" -> popups.add(FxPopup(ev.x, ev.y - 0.05f, "BLAST +${ev.value}!", Color(0xFFFACC15), 1.3f))
            }
            // Local shot/cannon haptics already fired on thumb release; trigger haptics for impacts/pickups.
            if (ev.targetPeerId == myPeerId && ev.kind != "shot" && ev.kind != "cannon") {
                triggerArenaHaptic(context, ev.kind)
            }
        }
    }

    // 60fps local interpolation + FX decay loop (rememberUpdatedState keeps snapshot fresh!)
    val latestSnapshot by rememberUpdatedState(snapshot)
    LaunchedEffect(Unit) {
        var lastNs = 0L
        while (true) {
            withFrameNanos { ns ->
                val dt = if (lastNs == 0L) 0.016f else ((ns - lastNs) / 1_000_000_000f).coerceIn(0.001f, 0.05f)
                lastNs = ns

                val liveIds = HashSet<String>()
                for (p in latestSnapshot.players) {
                    liveIds.add(p.peerId)
                    val sm = smoothed.getOrPut(p.peerId) { SmoothedShip(p.x, p.y, p.angle) }
                    val alpha = (1f - kotlin.math.exp(-26f * dt)).coerceIn(0.2f, 1f)
                    sm.x += (p.x - sm.x) * alpha
                    sm.y += (p.y - sm.y) * alpha
                    var diff = p.angle - sm.angle
                    while (diff > PI) diff -= (2.0 * PI).toFloat()
                    while (diff < -PI) diff += (2.0 * PI).toFloat()
                    sm.angle += diff * alpha
                    sm.trail.addLast(sm.x to sm.y)
                    if (sm.trail.size > 12) sm.trail.removeFirst()
                }
                smoothed.keys.retainAll(liveIds)

                val liveBullets = HashSet<Int>()
                val snapSeq = latestSnapshot.seq
                for (b in latestSnapshot.bullets) {
                    liveBullets.add(b.id)
                    val existing = smoothedBullets[b.id]
                    if (existing == null) {
                        val sb = SmoothedBullet(
                            x = b.x,
                            y = b.y,
                            vx = b.vx,
                            vy = b.vy,
                            power = b.power,
                            colorIdx = b.colorIdx,
                            lastServerSeq = snapSeq,
                        )
                        sb.trail.addLast(b.x to b.y)
                        smoothedBullets[b.id] = sb
                    } else {
                        if (existing.lastServerSeq != snapSeq) {
                            existing.lastServerSeq = snapSeq
                            existing.vx = b.vx
                            existing.vy = b.vy
                            val err = hypot(b.x - existing.x, b.y - existing.y)
                            if (err > 0.12f) {
                                existing.x = b.x
                                existing.y = b.y
                            } else {
                                // Smoothly reconcile without snapping backwards on jitter
                                existing.x += (b.x - existing.x) * 0.42f
                                existing.y += (b.y - existing.y) * 0.42f
                            }
                        }
                        existing.x = (existing.x + existing.vx * dt).coerceIn(0.01f, 0.99f)
                        existing.y = (existing.y + existing.vy * dt).coerceIn(0.01f, 0.99f)
                        existing.trail.addLast(existing.x to existing.y)
                        val maxLen = if (existing.power > 0f) 14 else 7
                        while (existing.trail.size > maxLen) existing.trail.removeFirst()
                    }
                }
                smoothedBullets.keys.retainAll(liveBullets)

                shake = (shake - dt * 3.8f).coerceAtLeast(0f)
                var i = particles.size - 1
                while (i >= 0) {
                    val pt = particles[i]
                    pt.x += pt.vx * dt
                    pt.y += pt.vy * dt
                    val damp = kotlin.math.exp(-2.5f * dt)
                    pt.vx *= damp
                    pt.vy *= damp
                    pt.life -= dt * 2.1f
                    if (pt.life <= 0f) particles.removeAt(i)
                    i--
                }
                var rIdx = rings.size - 1
                while (rIdx >= 0) {
                    val rg = rings[rIdx]
                    rg.life -= dt * 2.5f
                    rg.r = PUCK_RADIUS * 0.6f + (rg.maxR - PUCK_RADIUS * 0.6f) * (1f - rg.life)
                    if (rg.life <= 0f) rings.removeAt(rIdx)
                    rIdx--
                }
                var pIdx = popups.size - 1
                while (pIdx >= 0) {
                    val pp = popups[pIdx]
                    pp.y -= dt * 0.08f
                    pp.life -= dt * 1.35f
                    if (pp.life <= 0f) popups.removeAt(pIdx)
                    pIdx--
                }
                frameTick = ns
            }
        }
    }

    val activeWire = (connectionState as? ConnectionState.Connected)?.activeTransport?.wireName ?: "off"
    val myPlayer = snapshot.players.firstOrNull { it.peerId == myPeerId }
    val myColor = myPlayer?.let { ArenaPalette[it.colorIdx.mod(ArenaPalette.size)] } ?: c.accent
    val ranked = snapshot.players.sortedWith(compareByDescending<dev.mobra.connekt.demo.ArenaPlayer> { it.score }.thenBy { it.name })

    val namePaint = remember {
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = android.graphics.Color.parseColor("#F4F4F6")
            textAlign = Paint.Align.CENTER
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
        // Unified Apps header matching File Drop & Video Stream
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
            Text("/  Ember Arena", style = ConnektType.heading, color = c.text1)
            Spacer(Modifier.weight(1f))
            if (snapshot.rttMs > 0.1) {
                Tag("${String.format(Locale.US, "%.0f", snapshot.rttMs)}ms", Tone.Success)
            }
            Tag(transportLabel(activeWire), if (activeWire == "off") Tone.Danger else Tone.Success)
        }

        // Compact live scoreboard + Match button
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
                    Tag("Waiting for PC Hub arena...", Tone.Warning)
                } else {
                    ranked.forEach { pl ->
                        val col = ArenaPalette[pl.colorIdx.mod(ArenaPalette.size)]
                        val isMe = pl.peerId == myPeerId
                        Row(
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(c.surface)
                                .border(
                                    width = if (isMe) 1.2.dp else 1.dp,
                                    color = if (isMe) col.copy(alpha = 0.75f) else c.border,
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
                            if (pl.combo >= 2) {
                                Text("x${pl.combo}", style = ConnektType.monoXs, color = c.accentText)
                            }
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
                text = if (matchActive) "${String.format(Locale.US, "%.0f", snapshot.timeLeft)}s End" else "45s Match",
                onClick = { app.sendArenaCtl(if (matchActive) "free" else "start") },
                size = ButtonSize.Md,
            )
        }

        // 1:1 Neon Obsidian Arena Canvas (fits available height cleanly above controls)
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
                    val sx = if (shake > 0f) (Random.nextFloat() - 0.5f) * shake * 11.dp.toPx() else 0f
                    val sy = if (shake > 0f) (Random.nextFloat() - 0.5f) * shake * 11.dp.toPx() else 0f
                    val tSec = (tick % 60_000_000_000L) / 1_000_000_000f

                    // Ambient Ember glow
                    drawRect(
                        brush = Brush.radialGradient(
                            colors = listOf(Color(0x16FF5A1F), Color.Transparent),
                            center = Offset(side / 2f + sx, side / 2f + sy),
                            radius = side * 0.65f,
                        ),
                    )

                    // Radar rings + dot grid
                    for (i in 1..3) {
                        drawCircle(
                            color = Color(0x0DFFFFFF),
                            radius = side * 0.14f * i,
                            center = Offset(side / 2f + sx, side / 2f + sy),
                            style = Stroke(width = 1.dp.toPx()),
                        )
                    }
                    val step = side / 10f
                    var gx = step
                    while (gx < side) {
                        var gy = step
                        while (gy < side) {
                            drawCircle(Color(0x289A9AA5), radius = 1.dp.toPx(), center = Offset(gx + sx, gy + sy))
                            gy += step
                        }
                        gx += step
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

                    // Energy Orbs
                    for (orb in snapshot.orbs) {
                        val px = orb.x * side + sx
                        val py = orb.y * side + sy
                        val pulse = 1f + sin(tSec * 8f + orb.id) * 0.14f
                        val r = ORB_RADIUS * side * pulse
                        val isGold = orb.value >= 3
                        val col = if (isGold) Color(0xFFFACC15) else Color(0xFFFF5A1F)

                        drawCircle(
                            brush = Brush.radialGradient(
                                colors = listOf(col.copy(alpha = 0.52f), Color.Transparent),
                                center = Offset(px, py),
                                radius = r * 2.5f,
                            ),
                            radius = r * 2.5f,
                            center = Offset(px, py),
                        )
                        if (isGold) {
                            val ang = tSec * 3f
                            val pts = listOf(
                                Offset(0f, -r * 1.15f),
                                Offset(r * 0.9f, 0f),
                                Offset(0f, r * 1.15f),
                                Offset(-r * 0.9f, 0f),
                            ).map { pt ->
                                Offset(
                                    px + pt.x * cos(ang) - pt.y * sin(ang),
                                    py + pt.x * sin(ang) + pt.y * cos(ang),
                                )
                            }
                            val path = Path().apply {
                                moveTo(pts[0].x, pts[0].y)
                                lineTo(pts[1].x, pts[1].y)
                                lineTo(pts[2].x, pts[2].y)
                                lineTo(pts[3].x, pts[3].y)
                                close()
                            }
                            drawPath(path, color = col)
                            drawPath(path, color = Color(0xFFFFFBEB), style = Stroke(width = 1.2.dp.toPx()))
                        } else {
                            drawCircle(col, radius = r * 0.78f, center = Offset(px, py))
                            drawCircle(Color(0xFFFFF3EB), radius = r * 0.34f, center = Offset(px, py))
                        }
                    }

                    // Projectiles: Pulse Bullets & Charged Plasma Cannonballs (60/120fps dead-reckoned)
                    for (b in smoothedBullets.values) {
                        val isCannon = b.power > 0f
                        val col = if (isCannon) Color(0xFFFACC15) else ArenaPalette[b.colorIdx.mod(ArenaPalette.size)]
                        val br = (if (isCannon) (0.022f + 0.014f * b.power) else 0.011f) * side
                        val bx = b.x * side + sx
                        val by = b.y * side + sy

                        val tr = b.trail
                        if (tr.size > 1) {
                            for (idx in 1 until tr.size) {
                                val frac = idx.toFloat() / tr.size
                                val p0 = tr[idx - 1]
                                val p1 = tr[idx]
                                val tCol = if (isCannon) {
                                    if (frac > 0.6f) Color(0xFFFACC15) else Color(0xFFFF5A1F)
                                } else {
                                    col
                                }
                                drawLine(
                                    color = tCol.copy(alpha = frac * 0.8f),
                                    start = Offset(p0.first * side + sx, p0.second * side + sy),
                                    end = Offset(p1.first * side + sx, p1.second * side + sy),
                                    strokeWidth = (br * 1.65f * frac).coerceAtLeast(2f),
                                    cap = StrokeCap.Round,
                                )
                            }
                        }

                        val haloR = br * if (isCannon) 3.0f else 2.2f
                        drawCircle(
                            brush = Brush.radialGradient(
                                colors = listOf(col.copy(alpha = if (isCannon) 0.85f else 0.65f), Color.Transparent),
                                center = Offset(bx, by),
                                radius = haloR,
                            ),
                            radius = haloR,
                            center = Offset(bx, by),
                        )
                        drawCircle(col, radius = br, center = Offset(bx, by))
                        drawCircle(Color(0xFFFFFFFF), radius = br * if (isCannon) 0.56f else 0.45f, center = Offset(bx, by))
                    }

                    // Players: directional cyber-ships with cannon barrel, forward chevron & charge core
                    namePaint.textSize = 11.sp.toPx()
                    for (pl in snapshot.players) {
                        val sm = smoothed[pl.peerId]
                        val cx = (sm?.x ?: pl.x) * side + sx
                        val cy = (sm?.y ?: pl.y) * side + sy
                        val angle = sm?.angle ?: pl.angle
                        val pr = PUCK_RADIUS * side
                        val col = ArenaPalette[pl.colorIdx.mod(ArenaPalette.size)]
                        val effectiveCharge = if (pl.peerId == myPeerId) maxOf(pl.charge, localCharge) else pl.charge
                        val isCharging = effectiveCharge > 0.04f
                        val isHit = pl.hitFlash > 0.2f

                        // Motion ribbon trail
                        val tr = sm?.trail
                        if (tr != null && tr.size > 2) {
                            for (idx in 1 until tr.size) {
                                val frac = idx.toFloat() / tr.size
                                val p0 = tr[idx - 1]
                                val p1 = tr[idx]
                                drawLine(
                                    color = col.copy(alpha = frac * 0.42f),
                                    start = Offset(p0.first * side + sx, p0.second * side + sy),
                                    end = Offset(p1.first * side + sx, p1.second * side + sy),
                                    strokeWidth = (pr * 0.95f * frac).coerceAtLeast(2f),
                                    cap = StrokeCap.Round,
                                )
                            }
                        }

                        // Outer neon halo
                        val haloCol = when {
                            isHit -> Color(0xFFFFFFFF)
                            isCharging -> Color(0xFFFACC15)
                            else -> col
                        }
                        drawCircle(
                            brush = Brush.radialGradient(
                                colors = listOf(haloCol.copy(alpha = if (isCharging) 0.58f else 0.42f), Color.Transparent),
                                center = Offset(cx, cy),
                                radius = pr * 2.1f,
                            ),
                            radius = pr * 2.1f,
                            center = Offset(cx, cy),
                        )

                        // Directional Ship rotated to heading `angle`
                        withTransform({
                            translate(cx, cy)
                            rotate(degrees = angle * 180f / PI.toFloat(), pivot = Offset.Zero)
                        }) {
                            // Forward cannon barrel
                            val barrelH = pr * 0.42f
                            drawRoundRect(
                                color = if (isHit) Color(0xFFFFFFFF) else col,
                                topLeft = Offset(pr * 0.48f, -barrelH / 2f),
                                size = Size(pr * 0.96f, barrelH),
                                cornerRadius = CornerRadius(barrelH / 2f, barrelH / 2f),
                            )
                            drawRoundRect(
                                color = Color(0xFFF8FAFC),
                                topLeft = Offset(pr * 1.18f, -barrelH * 0.30f),
                                size = Size(pr * 0.26f, barrelH * 0.60f),
                                cornerRadius = CornerRadius(barrelH / 3f, barrelH / 3f),
                            )

                            // Main hull
                            drawCircle(
                                color = if (isHit) Color(0xFF3A1D1D) else Color(0xFF141418),
                                radius = pr,
                                center = Offset.Zero,
                            )
                            drawCircle(
                                color = if (isHit) Color(0xFFFFFFFF) else col,
                                radius = pr,
                                center = Offset.Zero,
                                style = Stroke(width = (if (isHit) 3.2f else 2.4f).dp.toPx()),
                            )

                            // Crisp forward directional chevron pointing toward +X
                            val chev = Path().apply {
                                moveTo(pr * 0.66f, 0f)
                                lineTo(-pr * 0.36f, -pr * 0.46f)
                                lineTo(-pr * 0.12f, 0f)
                                lineTo(-pr * 0.36f, pr * 0.46f)
                                close()
                            }
                            drawPath(chev, color = if (isHit) Color(0xFFFFFFFF) else col)
                            drawPath(
                                chev,
                                color = Color(0x88FFFFFF),
                                style = Stroke(width = 1.dp.toPx(), join = StrokeJoin.Round),
                            )

                            // Swelling plasma charge orb right at the cannon muzzle!
                            if (isCharging) {
                                val orbR = pr * (0.28f + 0.56f * effectiveCharge) * (1f + sin(tSec * 28f) * 0.08f)
                                val muzzle = Offset(pr * 1.50f, 0f)
                                drawCircle(
                                    brush = Brush.radialGradient(
                                        colors = listOf(Color(0xD8FACC15), Color(0x44FF5A1F), Color.Transparent),
                                        center = muzzle,
                                        radius = orbR * 2.4f,
                                    ),
                                    radius = orbR * 2.4f,
                                    center = muzzle,
                                )
                                drawCircle(Color(0xFFFACC15), radius = orbR, center = muzzle)
                                drawCircle(Color(0xFFFFFFFF), radius = orbR * 0.55f, center = muzzle)
                            }
                        }

                        // Outer charge progress ring
                        if (isCharging) {
                            val arcR = pr + 5.dp.toPx()
                            drawArc(
                                color = if (effectiveCharge >= 0.95f) Color(0xFFFFFFFF) else Color(0xFFFACC15),
                                startAngle = -90f,
                                sweepAngle = 360f * effectiveCharge.coerceIn(0f, 1f),
                                useCenter = false,
                                topLeft = Offset(cx - arcR, cy - arcR),
                                size = Size(arcR * 2f, arcR * 2f),
                                style = Stroke(width = 2.4.dp.toPx(), cap = StrokeCap.Round),
                            )
                        }

                        // Nameplate (flip below ship if near top wall)
                        val nameY = if (cy - pr - 8.dp.toPx() < 14.dp.toPx()) cy + pr + 15.dp.toPx() else cy - pr - 8.dp.toPx()
                        drawContext.canvas.nativeCanvas.drawText(pl.name, cx, nameY, namePaint)
                    }

                    // Sparks
                    for (pt in particles) {
                        drawCircle(
                            color = pt.color.copy(alpha = pt.life.coerceIn(0f, 1f)),
                            radius = (pt.size * pt.life).dp.toPx(),
                            center = Offset(pt.x * side + sx, pt.y * side + sy),
                        )
                    }

                    // Floating popups
                    popupPaint.textSize = 12.sp.toPx()
                    for (pp in popups) {
                        popupPaint.color = pp.color.copy(alpha = pp.life.coerceIn(0f, 1f)).toArgb()
                        drawContext.canvas.nativeCanvas.drawText(pp.text, pp.x * side + sx, pp.y * side + sy, popupPaint)
                    }
                }

                // Center countdown or winner banner
                if (snapshot.mode == "countdown" || snapshot.mode == "over") {
                    Box(
                        modifier = Modifier
                            .align(Alignment.Center)
                            .clip(RoundedCornerShape(14.dp))
                            .background(Color(0xDD0A0A0E))
                            .border(1.dp, c.accent.copy(alpha = 0.65f), RoundedCornerShape(14.dp))
                            .padding(horizontal = 24.dp, vertical = 14.dp),
                    ) {
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            Text(
                                text = if (snapshot.mode == "countdown") "${snapshot.countdown.coerceAtLeast(1)}" else snapshot.winner.ifBlank { "FINISH" },
                                style = ConnektType.display,
                                color = Color(0xFFF4F4F6),
                            )
                            Text(
                                text = if (snapshot.mode == "countdown") "GET READY" else "MATCH WINNER",
                                style = ConnektType.monoXs,
                                color = Color(0xFFFF7A45),
                            )
                        }
                    }
                }
            }
        }

        // Bottom Dual-Thumb Control Deck:
        // Left (larger) = Circular Analog Joystick  |  Right = Circular Tap/Hold Charge Fire Button
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(172.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            // LEFT: Larger Circular Virtual Joystick (~58% width)
            Box(
                modifier = Modifier
                    .weight(1.42f)
                    .fillMaxHeight()
                    .clip(RoundedCornerShape(16.dp))
                    .background(c.surface)
                    .border(1.dp, if (joyActive) myColor.copy(alpha = 0.55f) else c.border, RoundedCornerShape(16.dp))
                    .pointerInput(Unit) {
                        var lastSendMs = 0L
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            val cx = size.width / 2f
                            val cy = size.height / 2f
                            val maxR = (minOf(size.width, size.height) * 0.36f).coerceAtLeast(1f)

                            fun applyPos(pos: Offset, forceSend: Boolean) {
                                val dx = pos.x - cx
                                val dy = pos.y - cy
                                val dist = hypot(dx, dy)
                                val clamped = minOf(dist, maxR)
                                val norm = if (dist > 0.001f) clamped / maxR else 0f
                                val rawVx = if (dist > 0.001f) (dx / dist) * norm else 0f
                                val rawVy = if (dist > 0.001f) (dy / dist) * norm else 0f
                                val vx = if (norm < 0.08f) 0f else rawVx
                                val vy = if (norm < 0.08f) 0f else rawVy
                                joyVx = vx
                                joyVy = vy
                                val now = SystemClock.elapsedRealtime()
                                if (forceSend || now - lastSendMs >= 20L) {
                                    lastSendMs = now
                                    app.sendArenaVel(vx, vy)
                                }
                            }

                            joyActive = true
                            applyPos(down.position, forceSend = true)

                            while (true) {
                                val event = awaitPointerEvent()
                                val change = event.changes.firstOrNull { it.id == down.id }
                                if (change == null || !change.pressed) {
                                    joyActive = false
                                    joyVx = 0f
                                    joyVy = 0f
                                    app.sendArenaVel(0f, 0f)
                                    break
                                }
                                applyPos(change.position, forceSend = false)
                            }
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val cx = size.width / 2f
                    val cy = size.height / 2f
                    val baseR = minOf(size.width, size.height) * 0.42f
                    val travelR = minOf(size.width, size.height) * 0.31f
                    val knobR = minOf(size.width, size.height) * 0.155f
                    val ringStroke = if (c.isDark) Color(0xFF2E2E36) else Color(0xFFD2D2DA)
                    val baseFill = if (c.isDark) Color(0xFF101014) else Color(0xFFF2F2F6)

                    // Outer circular well
                    drawCircle(baseFill, radius = baseR, center = Offset(cx, cy))
                    drawCircle(
                        color = if (joyActive) myColor.copy(alpha = 0.65f) else ringStroke,
                        radius = baseR,
                        center = Offset(cx, cy),
                        style = Stroke(width = (if (joyActive) 2.dp else 1.4.dp).toPx()),
                    )

                    // Inner guide circle
                    drawCircle(
                        color = ringStroke.copy(alpha = 0.55f),
                        radius = baseR * 0.52f,
                        center = Offset(cx, cy),
                        style = Stroke(width = 1.dp.toPx()),
                    )

                    // 4 subtle cardinal direction dots
                    val dotOffset = baseR * 0.80f
                    val dotCol = if (c.isDark) Color(0x559A9AA5) else Color(0x666E6E79)
                    for (k in 0 until 4) {
                        val a = k * (PI.toFloat() / 2f)
                        drawCircle(
                            color = dotCol,
                            radius = 2.2.dp.toPx(),
                            center = Offset(cx + cos(a) * dotOffset, cy + sin(a) * dotOffset),
                        )
                    }

                    // Active directional arc glow on rim
                    val mag = hypot(joyVx, joyVy)
                    if (joyActive && mag > 0.12f) {
                        val deg = atan2(joyVy, joyVx) * 180f / PI.toFloat()
                        drawArc(
                            color = myColor,
                            startAngle = deg - 28f,
                            sweepAngle = 56f,
                            useCenter = false,
                            topLeft = Offset(cx - baseR, cy - baseR),
                            size = Size(baseR * 2f, baseR * 2f),
                            style = Stroke(width = 3.2.dp.toPx(), cap = StrokeCap.Round),
                        )
                    }

                    // Thumbstick knob
                    val kx = cx + joyVx * travelR
                    val ky = cy + joyVy * travelR
                    drawCircle(
                        brush = Brush.radialGradient(
                            colors = listOf(myColor.copy(alpha = if (joyActive) 0.45f else 0.18f), Color.Transparent),
                            center = Offset(kx, ky),
                            radius = knobR * 1.9f,
                        ),
                        radius = knobR * 1.9f,
                        center = Offset(kx, ky),
                    )
                    drawCircle(
                        color = if (joyActive) myColor else (if (c.isDark) Color(0xFF26262E) else Color(0xFFE4E4EC)),
                        radius = knobR,
                        center = Offset(kx, ky),
                    )
                    drawCircle(
                        color = if (joyActive) Color(0x99FFFFFF) else myColor.copy(alpha = 0.7f),
                        radius = knobR,
                        center = Offset(kx, ky),
                        style = Stroke(width = 2.dp.toPx()),
                    )
                    drawCircle(
                        color = if (joyActive) Color(0xFFFFFFFF) else myColor,
                        radius = knobR * 0.34f,
                        center = Offset(kx, ky),
                    )
                }
                Text(
                    text = "MOVE",
                    style = ConnektType.monoXs,
                    color = c.text3,
                    modifier = Modifier
                        .align(Alignment.TopStart)
                        .padding(horizontal = 10.dp, vertical = 7.dp),
                )
            }

            // RIGHT: Circular Tap Bullet / Hold Charge Cannon Button (~42% width)
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .clip(RoundedCornerShape(16.dp))
                    .background(c.surface)
                    .border(
                        width = 1.dp,
                        color = when {
                            localCharge >= 0.95f -> Color(0xFFFACC15)
                            firePressed -> c.accent.copy(alpha = 0.75f)
                            else -> c.border
                        },
                        shape = RoundedCornerShape(16.dp),
                    )
                    .pointerInput(Unit) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            val downMs = SystemClock.elapsedRealtime()
                            firePressed = true
                            localCharge = 0f

                            var chargeJob: Job? = scope.launch {
                                var sentLow = false
                                var sentMid = false
                                var sentMax = false
                                var lastSendMs = 0L
                                var lastHumMs = 0L
                                while (isActive) {
                                    delay(25L)
                                    val now = SystemClock.elapsedRealtime()
                                    val held = now - downMs
                                    if (held >= 210L) {
                                        val p = ((held - 170f) / 860f).coerceIn(0.05f, 1f)
                                        localCharge = p
                                        if (now - lastSendMs >= 45L) {
                                            lastSendMs = now
                                            app.sendArenaCharge(p)
                                        }
                                        if (!sentLow && p >= 0.20f) {
                                            sentLow = true
                                            triggerArenaHaptic(context, "charge_low")
                                        } else if (!sentMid && p >= 0.55f) {
                                            sentMid = true
                                            triggerArenaHaptic(context, "charge_mid")
                                        } else if (!sentMax && p >= 0.95f) {
                                            sentMax = true
                                            lastHumMs = now
                                            triggerArenaHaptic(context, "charge_max")
                                        } else if (sentMax && now - lastHumMs >= 240L) {
                                            lastHumMs = now
                                            triggerArenaHaptic(context, "charge_hum")
                                        }
                                    }
                                }
                            }

                            while (true) {
                                val event = awaitPointerEvent()
                                val change = event.changes.firstOrNull { it.id == down.id }
                                if (change == null || !change.pressed) break
                            }

                            chargeJob?.cancel()
                            chargeJob = null
                            val held = SystemClock.elapsedRealtime() - downMs
                            val firePower = if (held < 210L) 0f else localCharge.coerceAtLeast(0.40f)
                            firePressed = false
                            localCharge = 0f
                            app.sendArenaFire(firePower)
                            triggerArenaHaptic(context, if (firePower >= 0.35f) "cannon" else "shot")
                        }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val cx = size.width / 2f
                    val cy = size.height / 2f
                    val outerR = minOf(size.width, size.height) * 0.40f
                    val coreR = outerR * (if (firePressed) 0.78f else 0.83f)
                    val trackCol = if (c.isDark) Color(0xFF2B2B33) else Color(0xFFD6D6DE)

                    // Charge glow halo
                    if (firePressed) {
                        val glowCol = if (localCharge > 0.2f) Color(0xFFFACC15) else c.accent
                        drawCircle(
                            brush = Brush.radialGradient(
                                colors = listOf(glowCol.copy(alpha = 0.48f + localCharge * 0.35f), Color.Transparent),
                                center = Offset(cx, cy),
                                radius = outerR * 1.45f,
                            ),
                            radius = outerR * 1.45f,
                            center = Offset(cx, cy),
                        )
                    }

                    // Outer progress track
                    drawCircle(
                        color = trackCol,
                        radius = outerR,
                        center = Offset(cx, cy),
                        style = Stroke(width = 4.dp.toPx()),
                    )

                    // Live charge sweep ring
                    if (localCharge > 0.02f) {
                        drawArc(
                            color = if (localCharge >= 0.95f) Color(0xFFFACC15) else Color(0xFFFF7A45),
                            startAngle = -90f,
                            sweepAngle = 360f * localCharge.coerceIn(0f, 1f),
                            useCenter = false,
                            topLeft = Offset(cx - outerR, cy - outerR),
                            size = Size(outerR * 2f, outerR * 2f),
                            style = Stroke(width = 4.5.dp.toPx(), cap = StrokeCap.Round),
                        )
                    }

                    // Solid Ember/Gold button core
                    val coreColor = when {
                        localCharge >= 0.95f -> Color(0xFFFACC15)
                        localCharge > 0.20f -> Color(0xFFFF7A2F)
                        else -> c.accent
                    }
                    drawCircle(color = coreColor, radius = coreR, center = Offset(cx, cy))
                }

                val isChargingNow = localCharge > 0.04f
                val btnTextColor = if (localCharge >= 0.95f) Color(0xFF1A0B04) else c.onAccent
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(
                        text = when {
                            localCharge >= 0.95f -> "MAX!"
                            isChargingNow -> "${(localCharge * 100).toInt()}%"
                            else -> "FIRE"
                        },
                        style = ConnektType.heading.copy(fontWeight = FontWeight.Bold),
                        color = btnTextColor,
                    )
                    Text(
                        text = if (isChargingNow) "CANNON" else "TAP / HOLD",
                        style = ConnektType.monoXs.copy(fontSize = 9.sp),
                        color = btnTextColor.copy(alpha = 0.82f),
                    )
                }
            }
        }
    }
}
