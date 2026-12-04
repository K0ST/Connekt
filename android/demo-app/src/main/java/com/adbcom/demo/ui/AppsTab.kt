package com.adbcom.demo.ui

import android.content.Intent
import android.media.MediaPlayer
import android.net.Uri
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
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
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.adbcom.demo.DemoApp
import com.adbcom.demo.FileDropItem
import com.adbcom.demo.FileDropProgress
import com.adbcom.demo.MiniAppScene
import com.adbcom.demo.VideoStreamState
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.PeerInfo
import kotlinx.coroutines.delay
import java.util.Locale

@Composable
fun AppsTab(
    app: DemoApp,
    peers: List<PeerInfo>,
    activeScene: MiniAppScene,
    fileDropItems: List<FileDropItem>,
    fileDropProgress: FileDropProgress?,
    videoStreamState: VideoStreamState,
    onOpenScene: (MiniAppScene) -> Unit,
    onNotify: (String) -> Unit,
) {
    when (activeScene) {
        MiniAppScene.HOME -> AppsGallery(onOpenScene = onOpenScene)
        MiniAppScene.FILE_DROP -> FileDropScreen(
            app = app,
            peers = peers,
            items = fileDropItems,
            progress = fileDropProgress,
            onBack = { onOpenScene(MiniAppScene.HOME) },
            onNotify = onNotify,
        )
        MiniAppScene.VIDEO_STREAM -> VideoStreamScreen(
            app = app,
            peers = peers,
            state = videoStreamState,
            onBack = { onOpenScene(MiniAppScene.HOME) },
            onNotify = onNotify,
        )
    }
}

@Composable
private fun AppsGallery(onOpenScene: (MiniAppScene) -> Unit) {
    val c = AdbComTheme.colors
    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text("Apps", style = AdbComType.title, color = c.text1)
                Text("Synced automatically with PC Hub", style = AdbComType.bodySm, color = c.text2)
            }
        }
        item {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(16.dp))
                    .background(c.surface)
                    .border(1.3.dp, c.accent.copy(alpha = 0.65f), RoundedCornerShape(16.dp))
                    .padding(16.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Box(
                            modifier = Modifier
                                .size(40.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.accentSubtle),
                            contentAlignment = Alignment.Center,
                        ) {
                            LcIcon(Icons.Send, tint = c.accentText, size = 18.dp)
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text("File Drop", style = AdbComType.heading, color = c.text1)
                            Text("PC <-> Phone  |  Phone <-> Phone", style = AdbComType.monoXs, color = c.text2)
                        }
                    }
                    Text("Send & receive any file straight to Download/AdbCom/.", style = AdbComType.bodySm, color = c.text2)
                    PrimaryButton(
                        text = "Open",
                        modifier = Modifier.fillMaxWidth(),
                        onClick = { onOpenScene(MiniAppScene.FILE_DROP) },
                    )
                }
            }
        }
        item {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(16.dp))
                    .background(c.surface)
                    .border(1.3.dp, c.info.copy(alpha = 0.55f), RoundedCornerShape(16.dp))
                    .padding(16.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Box(
                            modifier = Modifier
                                .size(40.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.infoBg),
                            contentAlignment = Alignment.Center,
                        ) {
                            LcIcon(Icons.Play, tint = c.info, size = 18.dp)
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Video Stream", style = AdbComType.heading, color = c.text1)
                            Text("PC -> Phone  |  Phone -> Phone", style = AdbComType.monoXs, color = c.text2)
                        }
                    }
                    Text("Stream any video in 64 KB chunks for live hardware playback.", style = AdbComType.bodySm, color = c.text2)
                    PrimaryButton(
                        text = "Open",
                        modifier = Modifier.fillMaxWidth(),
                        onClick = { onOpenScene(MiniAppScene.VIDEO_STREAM) },
                    )
                }
            }
        }
        item {
            PlannedAppCard(
                icon = Icons.Zap,
                iconBg = c.successBg,
                iconTint = c.success,
                title = "Mini-Game",
                subtitle = "Interactive low-latency game",
            )
        }
    }
}

@Composable
private fun PlannedAppCard(
    icon: Int,
    iconBg: Color,
    iconTint: Color,
    title: String,
    subtitle: String,
) {
    val c = AdbComTheme.colors
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(c.surface)
            .border(1.dp, c.border, RoundedCornerShape(16.dp))
            .padding(16.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(iconBg),
                contentAlignment = Alignment.Center,
            ) {
                LcIcon(icon, tint = iconTint, size = 18.dp)
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(title, style = AdbComType.heading, color = c.text1)
                Text(subtitle, style = AdbComType.bodySm, color = c.text2)
            }
            Tag("SOON")
        }
    }
}

@Composable
private fun FileDropScreen(
    app: DemoApp,
    peers: List<PeerInfo>,
    items: List<FileDropItem>,
    progress: FileDropProgress?,
    onBack: () -> Unit,
    onNotify: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val context = LocalContext.current
    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    var selectedTarget by rememberSaveable { mutableStateOf(Target.PC) }

    val effectiveTarget = if (
        selectedTarget == Target.PC ||
        selectedTarget == Target.ALL ||
        otherPeers.any { it.peerId == selectedTarget }
    ) {
        selectedTarget
    } else {
        Target.PC
    }
    val targetLabel = when (effectiveTarget) {
        Target.PC -> "PC"
        Target.ALL -> "All (${otherPeers.size + 1})"
        else -> otherPeers.firstOrNull { it.peerId == effectiveTarget }?.appName?.ifBlank { effectiveTarget } ?: effectiveTarget
    }

    val filePicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri != null) {
            app.sendFileDropUri(
                uri = uri,
                targets = listOf(effectiveTarget),
                targetLabel = targetLabel,
                onDone = onNotify,
            )
        }
    }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = "<- Apps",
                    style = AdbComType.label,
                    color = c.text2,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(c.surface2)
                        .clickable(onClick = onBack)
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                )
                Text("/  File Drop", style = AdbComType.heading, color = c.text1)
            }
        }

        item {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Send to", style = AdbComType.caption, color = c.text2)
                Row(
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Chip(
                        label = "PC",
                        icon = Icons.Monitor,
                        selected = effectiveTarget == Target.PC,
                        onClick = { selectedTarget = Target.PC },
                    )
                    otherPeers.forEach { p ->
                        Chip(
                            label = p.appName.ifBlank { p.peerId },
                            icon = Icons.Smartphone,
                            selected = effectiveTarget == p.peerId,
                            onClick = { selectedTarget = p.peerId },
                        )
                    }
                    Chip(
                        label = "All (${otherPeers.size + 1})",
                        icon = Icons.Radio,
                        selected = effectiveTarget == Target.ALL,
                        onClick = { selectedTarget = Target.ALL },
                    )
                }
            }
        }

        item {
            PrimaryButton(
                text = "Send a File",
                icon = Icons.Send,
                enabled = progress == null,
                modifier = Modifier.fillMaxWidth(),
                onClick = { filePicker.launch(arrayOf("*/*")) },
            )
        }

        if (progress != null) {
            item {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(c.surface)
                        .border(1.dp, c.accent.copy(alpha = 0.45f), RoundedCornerShape(12.dp))
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            text = progress.title,
                            style = AdbComType.monoXs,
                            color = c.text1,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            text = "${progress.rateLabel} ${(progress.fraction * 100).toInt()}%",
                            style = AdbComType.monoXs,
                            color = c.accentText,
                        )
                    }
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(5.dp)
                            .clip(RoundedCornerShape(99.dp))
                            .background(c.border),
                    ) {
                        Box(
                            modifier = Modifier
                                .fillMaxHeight()
                                .fillMaxWidth(progress.fraction.coerceIn(0.02f, 1f))
                                .background(c.accent),
                        )
                    }
                }
            }
        }

        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Recent", style = AdbComType.heading, color = c.text1, modifier = Modifier.weight(1f))
                Text("Download/AdbCom/", style = AdbComType.monoXs, color = c.text3)
            }
        }

        if (items.isEmpty()) {
            item {
                Text(
                    text = "No files yet. Tap Send a File above, or drop a file from PC Web Apps.",
                    style = AdbComType.bodySm,
                    color = c.text3,
                )
            }
        } else {
            items(items, key = { it.id }) { item ->
                FileDropRow(
                    item = item,
                    onOpen = {
                        if (item.contentUri.isNotEmpty()) {
                            runCatching {
                                val intent = Intent(Intent.ACTION_VIEW).apply {
                                    setDataAndType(Uri.parse(item.contentUri), item.mime.ifBlank { "*/*" })
                                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                                }
                                context.startActivity(Intent.createChooser(intent, item.filename))
                            }.onFailure { err ->
                                onNotify("No app to open ${item.filename}: ${err.message}")
                            }
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun FileDropRow(item: FileDropItem, onOpen: () -> Unit) {
    val c = AdbComTheme.colors
    val isOut = item.direction == "out"
    val ext = item.filename.substringAfterLast('.', "").uppercase(Locale.US).take(4).ifBlank { "FILE" }
    val badgeText = if (isOut) "SENT" else ext
    val badgeBg = when {
        isOut -> c.successBg
        ext == "APK" -> c.accentSubtle
        ext == "MP4" || ext == "ZIP" -> c.infoBg
        else -> c.surface2
    }
    val badgeTint = when {
        isOut -> c.success
        ext == "APK" -> c.accentText
        ext == "MP4" || ext == "ZIP" -> c.info
        else -> c.text2
    }
    val sub = if (isOut) {
        "To ${item.peerLabel} | ${DemoApp.formatBytes(item.bytes.toInt())}"
    } else {
        "From ${item.peerLabel} | ${DemoApp.formatBytes(item.bytes.toInt())}"
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .background(c.surface)
            .border(1.dp, c.border, RoundedCornerShape(14.dp))
            .padding(12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(
            modifier = Modifier
                .size(40.dp)
                .clip(RoundedCornerShape(9.dp))
                .background(badgeBg),
            contentAlignment = Alignment.Center,
        ) {
            Text(badgeText, style = AdbComType.tag.copy(fontWeight = FontWeight.Bold), color = badgeTint)
        }
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                text = item.filename,
                style = AdbComType.monoSm,
                color = c.text1,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(sub, style = AdbComType.monoXs, color = c.text2, maxLines = 1)
        }
        if (!isOut && item.contentUri.isNotEmpty()) {
            Box(
                modifier = Modifier
                    .clip(RoundedCornerShape(8.dp))
                    .background(c.surface2)
                    .clickable(onClick = onOpen)
                    .padding(horizontal = 12.dp, vertical = 7.dp),
            ) {
                Text("Open", style = AdbComType.caption, color = c.text1)
            }
        }
    }
}

@Composable
private fun VideoStreamScreen(
    app: DemoApp,
    peers: List<PeerInfo>,
    state: VideoStreamState,
    onBack: () -> Unit,
    onNotify: (String) -> Unit,
) {
    val c = AdbComTheme.colors
    val otherPeers = peers.filter { it.peerId != Adbcom.peerId }
    var selectedTarget by rememberSaveable { mutableStateOf(Target.PC) }
    val effectiveTarget = if (
        selectedTarget == Target.PC ||
        selectedTarget == Target.ALL ||
        otherPeers.any { it.peerId == selectedTarget }
    ) {
        selectedTarget
    } else {
        Target.PC
    }
    val targetLabel = when (effectiveTarget) {
        Target.PC -> "PC"
        Target.ALL -> "All (${otherPeers.size + 1})"
        else -> otherPeers.firstOrNull { it.peerId == effectiveTarget }?.appName?.ifBlank { effectiveTarget } ?: effectiveTarget
    }

    val videoPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri != null) {
            app.sendVideoStreamUri(
                uri = uri,
                targets = listOf(effectiveTarget),
                targetLabel = targetLabel,
                onDone = onNotify,
            )
        }
    }

    var surfaceHolder by remember { mutableStateOf<SurfaceHolder?>(null) }
    var surfaceReady by remember { mutableStateOf(false) }
    var activePlayer by remember { mutableStateOf<MediaPlayer?>(null) }
    var isPaused by remember(state.sessionId) { mutableStateOf(false) }

    val canAttach = state.sessionId > 0L &&
        state.buffer != null &&
        surfaceReady &&
        surfaceHolder != null &&
        (state.readyToPlay || state.eof)

    DisposableEffect(state.sessionId, canAttach) {
        val buf = state.buffer
        val holder = surfaceHolder
        var mp: MediaPlayer? = null
        if (canAttach && buf != null && holder != null) {
            runCatching {
                val player = MediaPlayer()
                player.setDisplay(holder)
                player.setDataSource(buf.createMediaDataSource())
                player.setOnVideoSizeChangedListener { _, w, h ->
                    app.reportVideoPlayback(player.isPlaying, w, h, player.currentPosition, player.duration)
                }
                player.setOnPreparedListener { p ->
                    p.start()
                    isPaused = false
                    app.reportVideoPlayback(true, p.videoWidth, p.videoHeight, p.currentPosition, p.duration)
                }
                player.setOnCompletionListener { p ->
                    isPaused = true
                    app.reportVideoPlayback(false, p.videoWidth, p.videoHeight, p.duration, p.duration)
                }
                player.setOnErrorListener { _, what, extra ->
                    onNotify("Player error ($what/$extra)")
                    true
                }
                player.prepareAsync()
                mp = player
                activePlayer = player
            }.onFailure { err ->
                onNotify("Video init failed: ${err.message}")
            }
        }
        onDispose {
            activePlayer = null
            mp?.let { p ->
                runCatching { if (p.isPlaying) p.stop() }
                runCatching { p.release() }
            }
        }
    }

    LaunchedEffect(activePlayer) {
        val p = activePlayer ?: return@LaunchedEffect
        while (activePlayer === p) {
            runCatching {
                app.reportVideoPlayback(
                    playing = p.isPlaying,
                    width = p.videoWidth,
                    height = p.videoHeight,
                    positionMs = p.currentPosition,
                    durationMs = p.duration.coerceAtLeast(0),
                )
            }
            delay(400L)
        }
    }

    val aspect = if (state.videoWidth > 0 && state.videoHeight > 0) {
        (state.videoWidth.toFloat() / state.videoHeight.toFloat()).coerceIn(0.6f, 2.4f)
    } else {
        16f / 9f
    }
    val bufFrac = when {
        state.eof -> 1f
        state.expectedBytes > 0L -> (state.receivedBytes.toFloat() / state.expectedBytes.toFloat()).coerceIn(0f, 1f)
        else -> 0f
    }

    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = "<- Apps",
                    style = AdbComType.label,
                    color = c.text2,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(c.surface2)
                        .clickable(onClick = onBack)
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                )
                Text("/  Video Stream", style = AdbComType.heading, color = c.text1)
            }
        }

        item {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .aspectRatio(aspect)
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color.Black)
                    .border(1.dp, c.border, RoundedCornerShape(14.dp)),
                contentAlignment = Alignment.Center,
            ) {
                AndroidView(
                    modifier = Modifier.fillMaxSize(),
                    factory = { ctx ->
                        SurfaceView(ctx).apply {
                            holder.addCallback(
                                object : SurfaceHolder.Callback {
                                    override fun surfaceCreated(h: SurfaceHolder) {
                                        surfaceHolder = h
                                        surfaceReady = true
                                    }

                                    override fun surfaceChanged(h: SurfaceHolder, f: Int, w: Int, ht: Int) {}

                                    override fun surfaceDestroyed(h: SurfaceHolder) {
                                        surfaceReady = false
                                        surfaceHolder = null
                                    }
                                },
                            )
                        }
                    },
                )
                if (state.sessionId == 0L) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                        modifier = Modifier.padding(20.dp),
                    ) {
                        LcIcon(Icons.Play, tint = c.text3, size = 26.dp)
                        Text(
                            text = "Drop a video on PC Web Apps to play live here.",
                            style = AdbComType.bodySm,
                            color = c.text3,
                        )
                    }
                }
            }
        }

        if (state.sessionId > 0L) {
            item {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(c.surface)
                        .border(1.dp, c.border, RoundedCornerShape(14.dp))
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(c.accentSubtle)
                                .clickable {
                                    val p = activePlayer ?: return@clickable
                                    runCatching {
                                        if (p.isPlaying) {
                                            p.pause()
                                            isPaused = true
                                        } else {
                                            p.start()
                                            isPaused = false
                                        }
                                    }
                                }
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                        ) {
                            Text(
                                text = if (isPaused) "Play" else "Pause",
                                style = AdbComType.caption,
                                color = c.accentText,
                            )
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = state.filename,
                                style = AdbComType.monoSm,
                                color = c.text1,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            val statusLine = if (state.eof) {
                                "From ${state.fromLabel} | ${fmtTimeMs(state.positionMs)} / ${fmtTimeMs(state.durationMs)}"
                            } else {
                                String.format(
                                    Locale.US,
                                    "Streaming %s / %s | %.1f MB/s",
                                    DemoApp.formatBytes(state.receivedBytes.toInt()),
                                    DemoApp.formatBytes(state.expectedBytes.toInt()),
                                    state.mbps,
                                )
                            }
                            Text(statusLine, style = AdbComType.monoXs, color = c.text2, maxLines = 1)
                        }
                    }
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(4.dp)
                            .clip(RoundedCornerShape(99.dp))
                            .background(c.border),
                    ) {
                        Box(
                            modifier = Modifier
                                .fillMaxHeight()
                                .fillMaxWidth(bufFrac.coerceIn(0.02f, 1f))
                                .background(if (state.eof) c.success else c.accent),
                        )
                    }
                }
            }
        }

        item {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Stream a video to", style = AdbComType.caption, color = c.text2)
                Row(
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Chip(
                        label = "PC",
                        icon = Icons.Monitor,
                        selected = effectiveTarget == Target.PC,
                        onClick = { selectedTarget = Target.PC },
                    )
                    otherPeers.forEach { p ->
                        Chip(
                            label = p.appName.ifBlank { p.peerId },
                            icon = Icons.Smartphone,
                            selected = effectiveTarget == p.peerId,
                            onClick = { selectedTarget = p.peerId },
                        )
                    }
                    Chip(
                        label = "All (${otherPeers.size + 1})",
                        icon = Icons.Radio,
                        selected = effectiveTarget == Target.ALL,
                        onClick = { selectedTarget = Target.ALL },
                    )
                }
            }
        }

        item {
            PrimaryButton(
                text = "Stream a Video",
                icon = Icons.Play,
                enabled = state.sendProgress == null,
                modifier = Modifier.fillMaxWidth(),
                onClick = { videoPicker.launch(arrayOf("video/*")) },
            )
        }

        val sp = state.sendProgress
        if (sp != null) {
            item {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(c.surface)
                        .border(1.dp, c.accent.copy(alpha = 0.45f), RoundedCornerShape(12.dp))
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(sp.title, style = AdbComType.monoXs, color = c.text1, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                        Spacer(Modifier.width(8.dp))
                        Text("${sp.rateLabel} ${(sp.fraction * 100).toInt()}%", style = AdbComType.monoXs, color = c.accentText)
                    }
                    Box(modifier = Modifier.fillMaxWidth().height(4.dp).clip(RoundedCornerShape(99.dp)).background(c.border)) {
                        Box(modifier = Modifier.fillMaxHeight().fillMaxWidth(sp.fraction.coerceIn(0.02f, 1f)).background(c.accent))
                    }
                }
            }
        }
    }
}

private fun fmtTimeMs(ms: Int): String {
    val totalSec = (ms / 1000).coerceAtLeast(0)
    val m = totalSec / 60
    val s = totalSec % 60
    return String.format(Locale.US, "%02d:%02d", m, s)
}
