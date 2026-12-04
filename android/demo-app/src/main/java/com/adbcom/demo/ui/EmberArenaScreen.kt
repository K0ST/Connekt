package com.adbcom.demo.ui

import android.content.Context
import android.graphics.Paint
import android.graphics.Typeface
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Build
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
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
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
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
import com.adbcom.demo.ArenaSnapshot
import com.adbcom.demo.DemoApp
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.protocol.ConnectionState
import java.util.Locale
import kotlin.math.PI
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

private const val PUCK_RADIUS = 0.044f
private const val ORB_RADIUS = 0.022f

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

private data class SmoothedPuck(
    var x: Float,
    var y: Float,
    val trail: ArrayDeque<Pair<Float, Float>> = ArrayDeque(16),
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
                "steal" -> VibrationEffect.createWaveform(longArrayOf(0, 35, 35, 55), intArrayOf(0, 220, 0, 255), -1)
                "hit" -> VibrationEffect.createOneShot(42L, 200)
                "dash" -> VibrationEffect.createOneShot(24L, 170)
                else -> VibrationEffect.createOneShot(14L, 120)
            }
            vib.vibrate(effect)
        } else {
            @Suppress("DEPRECATION")
            vib.vibrate(if (kind == "hit" || kind == "steal") 40L else 18L)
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
    val c = AdbComTheme.colors
    val context = LocalContext.current
    val myPeerId = Adbcom.peerId

    var useTilt by remember { mutableStateOf(false) }
    var aimActive by remember { mutableStateOf(false) }
    var aimX by remember { mutableFloatStateOf(0.5f) }
    var aimY by remember { mutableFloatStateOf(0.5f) }
    var frameTick by remember { mutableLongStateOf(0L) }
    var fpsSmooth by remember { mutableFloatStateOf(60f) }

    val smoothed = remember { LinkedHashMap<String, SmoothedPuck>() }
    val particles = remember { ArrayList<FxParticle>() }
    val rings = remember { ArrayList<FxRing>() }
    val popups = remember { ArrayList<FxPopup>() }
    var shake by remember { mutableFloatStateOf(0f) }
    var lastSeqHandled by remember { mutableLongStateOf(0L) }
    var lastSendMs by remember { mutableLongStateOf(0L) }
    var lastTiltVx by remember { mutableFloatStateOf(0f) }
    var lastTiltVy by remember { mutableFloatStateOf(0f) }

    // Consume new server events -> spawn particles, shockwaves, popups & real Android haptics!
    LaunchedEffect(snapshot.seq) {
        if (snapshot.seq <= lastSeqHandled) return@LaunchedEffect
        lastSeqHandled = snapshot.seq
        for (ev in snapshot.events) {
            val col = if (ev.kind == "orb" && ev.value >= 3) {
                Color(0xFFFACC15)
            } else {
                ArenaPalette[ev.colorIdx.mod(ArenaPalette.size)]
            }
            val count = when (ev.kind) {
                "steal" -> 22
                "hit" -> 16
                else -> 14
            }
            repeat(count) {
                val a = Random.nextFloat() * (2f * PI.toFloat())
                val sp = (0.14f + Random.nextFloat() * 0.42f) * if (ev.kind == "steal") 1.3f else 1f
                particles.add(
                    FxParticle(
                        x = ev.x,
                        y = ev.y,
                        vx = cos(a) * sp,
                        vy = sin(a) * sp,
                        life = 1f,
                        color = col,
                        size = 2.5f + Random.nextFloat() * 3f,
                    ),
                )
            }
            rings.add(
                FxRing(
                    x = ev.x,
                    y = ev.y,
                    r = PUCK_RADIUS * 0.7f,
                    maxR = when (ev.kind) {
                        "steal" -> 0.24f
                        "dash" -> 0.18f
                        else -> 0.15f
                    },
                    life = 1f,
                    color = col,
                ),
            )
            if (ev.kind == "hit" || ev.kind == "steal") {
                shake = (shake + if (ev.kind == "steal") 0.85f else 0.5f).coerceAtMost(1f)
            }
            if (ev.kind == "orb") {
                popups.add(FxPopup(ev.x, ev.y - 0.03f, "+${ev.value}", col, 1f))
            } else if (ev.kind == "steal") {
                popups.add(FxPopup(ev.x, ev.y - 0.04f, "STEAL +1!", Color(0xFFFACC15), 1.2f))
            }
            if (ev.targetPeerId == myPeerId) {
                triggerArenaHaptic(context, ev.kind)
            }
        }
    }

    // Optional Accelerometer Tilt Control
    DisposableEffect(useTilt) {
        if (!useTilt) {
            onDispose { }
        } else {
            val mgr = context.getSystemService(Context.SENSOR_SERVICE) as? SensorManager
            val accel = mgr?.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)
            val listener = object : SensorEventListener {
                override fun onSensorChanged(event: SensorEvent) {
                    val now = SystemClock.elapsedRealtime()
                    if (now - lastSendMs < 25L) return
                    lastSendMs = now
                    // Phone held upright/slightly tilted: -x steers right, (y - 4.5) steers down.
                    val vx = (-event.values[0] / 4.2f).coerceIn(-1f, 1f)
                    val vy = ((event.values[1] - 4.2f) / 4.2f).coerceIn(-1f, 1f)
                    val deadVx = if (kotlin.math.abs(vx) < 0.12f) 0f else vx
                    val deadVy = if (kotlin.math.abs(vy) < 0.12f) 0f else vy
                    lastTiltVx = deadVx
                    lastTiltVy = deadVy
                    app.sendArenaVel(deadVx, deadVy)
                }

                override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit
            }
            if (mgr != null && accel != null) {
                mgr.registerListener(listener, accel, SensorManager.SENSOR_DELAY_GAME)
            }
            onDispose {
                mgr?.unregisterListener(listener)
                app.sendArenaVel(0f, 0f)
            }
        }
    }

    // 60fps local interpolation + FX decay loop (uses rememberUpdatedState so latest 30Hz snapshot is always read!)
    val latestSnapshot by rememberUpdatedState(snapshot)
    LaunchedEffect(Unit) {
        var lastNs = 0L
        while (true) {
            withFrameNanos { ns ->
                val dt = if (lastNs == 0L) 0.016f else ((ns - lastNs) / 1_000_000_000f).coerceIn(0.001f, 0.05f)
                lastNs = ns
                fpsSmooth = fpsSmooth * 0.9f + (1f / dt) * 0.1f

                val liveIds = HashSet<String>()
                for (p in latestSnapshot.players) {
                    liveIds.add(p.peerId)
                    val sm = smoothed.getOrPut(p.peerId) { SmoothedPuck(p.x, p.y) }
                    val alpha = (1f - kotlin.math.exp(-26f * dt)).coerceIn(0.2f, 1f)
                    sm.x += (p.x - sm.x) * alpha
                    sm.y += (p.y - sm.y) * alpha
                    sm.trail.addLast(sm.x to sm.y)
                    if (sm.trail.size > 14) sm.trail.removeFirst()
                }
                smoothed.keys.retainAll(liveIds)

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
                    rg.r = PUCK_RADIUS * 0.7f + (rg.maxR - PUCK_RADIUS * 0.7f) * (1f - rg.life)
                    if (rg.life <= 0f) rings.removeAt(rIdx)
                    rIdx--
                }
                var pIdx = popups.size - 1
                while (pIdx >= 0) {
                    val pp = popups[pIdx]
                    pp.y -= dt * 0.08f
                    pp.life -= dt * 1.4f
                    if (pp.life <= 0f) popups.removeAt(pIdx)
                    pIdx--
                }
                frameTick = ns
            }
        }
    }

    val activeWire = (connectionState as? ConnectionState.Connected)?.activeTransport?.wireName ?: "off"
    val myPlayer = snapshot.players.firstOrNull { it.peerId == myPeerId }
    val ranked = snapshot.players.sortedWith(compareByDescending<com.adbcom.demo.ArenaPlayer> { it.score }.thenBy { it.name })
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
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        // Header bar: Back + Title + Live Telemetry (RTT + Transport + Timer)
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SecondaryButton(text = "Apps", onClick = onBack, size = ButtonSize.Md)
            Text("Ember Arena", style = AdbComType.heading, color = c.text1)
            Spacer(Modifier.weight(1f))
            if (snapshot.rttMs > 0.1) {
                Tag("${String.format(Locale.US, "%.0f", snapshot.rttMs)}ms", Tone.Success)
            }
            Tag(transportLabel(activeWire), if (activeWire == "off") Tone.Danger else Tone.Success)
            Tag(
                if (snapshot.mode == "free") "FREE" else "${String.format(Locale.US, "%.0f", snapshot.timeLeft)}s",
                if (snapshot.mode == "play") Tone.Info else Tone.Neutral,
            )
        }

        // Compact live horizontal scoreboard
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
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
                                color = if (isMe) col.copy(alpha = 0.7f) else c.border,
                                shape = RoundedCornerShape(8.dp),
                            )
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(col),
                        )
                        Text(pl.name, style = AdbComType.caption, color = c.text1)
                        if (pl.combo >= 2) {
                            Text("x${pl.combo}", style = AdbComType.monoXs, color = c.accentText)
                        }
                        Text(
                            "${pl.score}",
                            style = AdbComType.mono.copy(fontWeight = FontWeight.SemiBold),
                            color = c.text1,
                        )
                    }
                }
            }
        }

        // 1:1 Neon Obsidian Arena Canvas
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .aspectRatio(1f)
                .clip(RoundedCornerShape(14.dp))
                .background(Color(0xFF09090D))
                .border(1.2.dp, c.borderStrong, RoundedCornerShape(14.dp))
                .pointerInput(useTilt) {
                    if (useTilt) return@pointerInput
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        val side = size.width.coerceAtLeast(1).toFloat()
                        aimActive = true
                        aimX = (down.position.x / side).coerceIn(0.03f, 0.97f)
                        aimY = (down.position.y / side).coerceIn(0.03f, 0.97f)
                        app.sendArenaAim(aimX, aimY, true)
                        lastSendMs = SystemClock.elapsedRealtime()
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull() ?: break
                            if (!change.pressed) {
                                aimActive = false
                                app.sendArenaAim(aimX, aimY, false)
                                break
                            }
                            aimX = (change.position.x / side).coerceIn(0.03f, 0.97f)
                            aimY = (change.position.y / side).coerceIn(0.03f, 0.97f)
                            val now = SystemClock.elapsedRealtime()
                            if (now - lastSendMs >= 20L) {
                                lastSendMs = now
                                app.sendArenaAim(aimX, aimY, true)
                            }
                        }
                    }
                },
        ) {
            Canvas(modifier = Modifier.fillMaxSize()) {
                // Reference frameTick to trigger 60fps redraw
                val tick = frameTick
                val side = size.minDimension
                val sx = if (shake > 0f) (Random.nextFloat() - 0.5f) * shake * 12.dp.toPx() else 0f
                val sy = if (shake > 0f) (Random.nextFloat() - 0.5f) * shake * 12.dp.toPx() else 0f
                val tSec = (tick % 60_000_000_000L) / 1_000_000_000f

                // Radial ambient Ember glow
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
                        color = rg.color.copy(alpha = (rg.life * 0.75f).coerceIn(0f, 1f)),
                        radius = rg.r * side,
                        center = Offset(rg.x * side + sx, rg.y * side + sy),
                        style = Stroke(width = (2.5f * rg.life).dp.toPx()),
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

                // Players: trails, tether, puck, dash ring, nameplate
                val dashPathEffect = PathEffect.dashPathEffect(floatArrayOf(10f, 10f), 0f)
                namePaint.textSize = 11.sp.toPx()

                for (pl in snapshot.players) {
                    val sm = smoothed[pl.peerId]
                    val cx = (sm?.x ?: pl.x) * side + sx
                    val cy = (sm?.y ?: pl.y) * side + sy
                    val pr = PUCK_RADIUS * side
                    val col = ArenaPalette[pl.colorIdx.mod(ArenaPalette.size)]
                    val isHot = hypot(pl.vx, pl.vy) > 0.85f

                    // Motion ribbon trail
                    val tr = sm?.trail
                    if (tr != null && tr.size > 2) {
                        for (i in 1 until tr.size) {
                            val frac = i.toFloat() / tr.size
                            val p0 = tr[i - 1]
                            val p1 = tr[i]
                            drawLine(
                                color = (if (isHot) Color(0xFFFACC15) else col).copy(alpha = frac * (if (isHot) 0.75f else 0.42f)),
                                start = Offset(p0.first * side + sx, p0.second * side + sy),
                                end = Offset(p1.first * side + sx, p1.second * side + sy),
                                strokeWidth = (pr * 1.15f * frac).coerceAtLeast(2f),
                                cap = StrokeCap.Round,
                            )
                        }
                    }

                    // Aim tether for my touch drag
                    if (pl.peerId == myPeerId && aimActive && !useTilt) {
                        val tx = aimX * side + sx
                        val ty = aimY * side + sy
                        drawLine(
                            color = col.copy(alpha = 0.55f),
                            start = Offset(cx, cy),
                            end = Offset(tx, ty),
                            strokeWidth = 1.6.dp.toPx(),
                            pathEffect = dashPathEffect,
                        )
                        drawCircle(
                            color = col.copy(alpha = 0.7f),
                            radius = 6.dp.toPx(),
                            center = Offset(tx, ty),
                            style = Stroke(width = 1.5.dp.toPx()),
                        )
                    }

                    // Outer neon halo
                    drawCircle(
                        brush = Brush.radialGradient(
                            colors = listOf((if (isHot) Color(0xFFFACC15) else col).copy(alpha = 0.45f), Color.Transparent),
                            center = Offset(cx, cy),
                            radius = pr * 2.1f,
                        ),
                        radius = pr * 2.1f,
                        center = Offset(cx, cy),
                    )

                    // Puck body
                    drawCircle(Color(0xFF141418), radius = pr, center = Offset(cx, cy))
                    drawCircle(
                        color = if (isHot) Color(0xFFFACC15) else col,
                        radius = pr,
                        center = Offset(cx, cy),
                        style = Stroke(width = if (isHot) 3.2.dp.toPx() else 2.4.dp.toPx()),
                    )
                    drawCircle(col, radius = pr * 0.42f, center = Offset(cx, cy))

                    // Dash cooldown ring
                    val readyFrac = (1f - pl.dashCd.coerceIn(0f, 1f))
                    val arcR = pr + 4.5.dp.toPx()
                    drawArc(
                        color = if (readyFrac >= 0.99f) col else Color(0x38FFFFFF),
                        startAngle = -90f,
                        sweepAngle = 360f * readyFrac,
                        useCenter = false,
                        topLeft = Offset(cx - arcR, cy - arcR),
                        size = Size(arcR * 2f, arcR * 2f),
                        style = Stroke(width = 1.8.dp.toPx(), cap = StrokeCap.Round),
                    )

                    // Nameplate
                    drawContext.canvas.nativeCanvas.drawText(pl.name, cx, cy - pr - 8.dp.toPx(), namePaint)
                }

                // Sparks
                for (pt in particles) {
                    drawCircle(
                        color = pt.color.copy(alpha = pt.life.coerceIn(0f, 1f)),
                        radius = (pt.size * pt.life).dp.toPx(),
                        center = Offset(pt.x * side + sx, pt.y * side + sy),
                    )
                }

                // Floating score popups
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
                            style = AdbComType.display,
                            color = Color(0xFFF4F4F6),
                        )
                        Text(
                            text = if (snapshot.mode == "countdown") "GET READY" else "MATCH WINNER",
                            style = AdbComType.monoXs,
                            color = Color(0xFFFF7A45),
                        )
                    }
                }
            }
        }

        // Bottom Controls Deck: Touch/Tilt toggle + Match button + Big Ember DASH CTA
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Segmented(
                options = listOf("Touch", "Tilt"),
                selectedIndex = if (useTilt) 1 else 0,
                onSelect = { useTilt = (it == 1) },
                modifier = Modifier.weight(1f),
            )
            SecondaryButton(
                text = if (snapshot.mode == "play" || snapshot.mode == "countdown") "End" else "45s Match",
                onClick = {
                    val act = if (snapshot.mode == "play" || snapshot.mode == "countdown") "free" else "start"
                    app.sendArenaCtl(act)
                },
                size = ButtonSize.Md,
            )
        }

        val dashReady = (myPlayer?.dashCd ?: 0f) <= 0.02f
        PrimaryButton(
            text = if (dashReady) "DASH SHOCKWAVE" else "RECHARGING...",
            icon = Icons.Zap,
            enabled = dashReady,
            modifier = Modifier.fillMaxWidth(),
            onClick = {
                val dx = if (useTilt) lastTiltVx else if (aimActive && myPlayer != null) aimX - myPlayer.x else 0f
                val dy = if (useTilt) lastTiltVy else if (aimActive && myPlayer != null) aimY - myPlayer.y else 0f
                app.sendArenaDash(dx, dy)
            },
        )
    }
}
