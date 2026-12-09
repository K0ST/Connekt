package dev.mobra.connekt.demo.ui

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.SurfaceTexture
import android.media.MediaPlayer
import android.net.Uri
import android.view.Surface
import android.view.TextureView
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import dev.mobra.connekt.FileSegmentState
import dev.mobra.connekt.demo.ArenaSnapshot
import dev.mobra.connekt.demo.DemoApp
import dev.mobra.connekt.demo.FileDropItem
import dev.mobra.connekt.demo.FileDropProgress
import dev.mobra.connekt.demo.MiniAppScene
import dev.mobra.connekt.demo.PongSnapshot
import dev.mobra.connekt.demo.VideoStreamRole
import dev.mobra.connekt.demo.VideoStreamState
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.PeerInfo
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean

@Composable
fun AppsTab(
    app: DemoApp,
    connectionState: ConnectionState,
    peers: List<PeerInfo>,
    activeScene: MiniAppScene,
    fileDropItems: List<FileDropItem>,
    fileDropProgress: FileDropProgress?,
    videoStreamState: VideoStreamState,
    arenaState: ArenaSnapshot,
    pongState: PongSnapshot,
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
        MiniAppScene.EMBER_ARENA -> EmberArenaScreen(
            app = app,
            connectionState = connectionState,
            snapshot = arenaState,
            onBack = { onOpenScene(MiniAppScene.HOME) },
        )
        MiniAppScene.NEON_PONG -> NeonPongScreen(
            app = app,
            connectionState = connectionState,
            snapshot = pongState,
            onBack = { onOpenScene(MiniAppScene.HOME) },
        )
    }
}

@Composable
private fun AppsGallery(onOpenScene: (MiniAppScene) -> Unit) {
    val c = ConnektTheme.colors
    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text("Apps", style = ConnektType.title, color = c.text1)
                Text("Synced automatically with PC Hub", style = ConnektType.bodySm, color = c.text2)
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
                            Text("File Drop", style = ConnektType.heading, color = c.text1)
                            Text("PC <-> Phone  |  Phone <-> Phone", style = ConnektType.monoXs, color = c.text2)
                        }
                    }
                    Text("Send any file across devices.", style = ConnektType.bodySm, color = c.text2)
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
                            Text("Video Stream", style = ConnektType.heading, color = c.text1)
                            Text("PC -> Phone  |  Phone -> Phone", style = ConnektType.monoXs, color = c.text2)
                        }
                    }
                    Text("Live frame mirror with synced seek.", style = ConnektType.bodySm, color = c.text2)
                    PrimaryButton(
                        text = "Open",
                        modifier = Modifier.fillMaxWidth(),
                        onClick = { onOpenScene(MiniAppScene.VIDEO_STREAM) },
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
                    .border(1.3.dp, c.success.copy(alpha = 0.55f), RoundedCornerShape(16.dp))
                    .padding(16.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Box(
                            modifier = Modifier
                                .size(40.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(c.successBg),
                            contentAlignment = Alignment.Center,
                        ) {
                            LcIcon(Icons.Zap, tint = c.success, size = 18.dp)
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Ember Arena", style = ConnektType.heading, color = c.text1)
                            Text("60fps  |  Joystick & Cannon", style = ConnektType.monoXs, color = c.text2)
                        }
                        Tag("LIVE", Tone.Success)
                    }
                    Text("Real-time multi-device arena shooter.", style = ConnektType.bodySm, color = c.text2)
                    PrimaryButton(
                        text = "Play Now",
                        modifier = Modifier.fillMaxWidth(),
                        onClick = { onOpenScene(MiniAppScene.EMBER_ARENA) },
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
                    .border(1.3.dp, Color(0x8CC084FC), RoundedCornerShape(16.dp))
                    .padding(16.dp),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Box(
                            modifier = Modifier
                                .size(40.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(Color(0x24C084FC)),
                            contentAlignment = Alignment.Center,
                        ) {
                            LcIcon(Icons.Activity, tint = Color(0xFFC084FC), size = 18.dp)
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Neon Pong", style = ConnektType.heading, color = c.text1)
                            Text("60fps  |  Multi-Wall Rally", style = ConnektType.monoXs, color = c.text2)
                        }
                        Tag("LIVE", Tone.Success)
                    }
                    Text("Multi-wall arcade rally across devices.", style = ConnektType.bodySm, color = c.text2)
                    PrimaryButton(
                        text = "Play Now",
                        modifier = Modifier.fillMaxWidth(),
                        onClick = { onOpenScene(MiniAppScene.NEON_PONG) },
                    )
                }
            }
        }
    }
}

// The Android picker can stay open while the selected peer disconnects.
@Composable
private fun rememberDocumentPicker(
    mime: String,
    onNotify: (String) -> Unit,
    onPicked: (Uri, String) -> Unit,
): (String) -> Unit {
    var pendingTarget by rememberSaveable { mutableStateOf<String?>(null) }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val requested = pendingTarget
        pendingTarget = null
        if (uri != null) {
            val target = requested?.let { deliveryTarget(it, ConnektClient.peers.value) }
            if (target == null || !ConnektClient.isConnected) {
                onNotify("Target disconnected. Choose an online target.")
            } else {
                onPicked(uri, target)
            }
        }
    }
    return { target ->
        pendingTarget = target
        picker.launch(arrayOf(mime))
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
    val c = ConnektTheme.colors
    val context = LocalContext.current
    val otherPeers = peers.filter { it.peerId != ConnektClient.peerId }
    var selectedTarget by rememberSaveable { mutableStateOf(Target.PC) }

    val canSend = deliveryTarget(selectedTarget, otherPeers) != null
    val filePicker = rememberDocumentPicker("*/*", onNotify) { uri, target ->
        app.sendFileDropUri(
            uri = uri,
            targets = listOf(target),
            targetLabel = app.displayNameFor(target),
            onDone = onNotify,
        )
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
                    style = ConnektType.label,
                    color = c.text2,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(c.surface2)
                        .clickable(onClick = onBack)
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                )
                Text("/  File Drop", style = ConnektType.heading, color = c.text1)
            }
        }

        item {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Send to", style = ConnektType.caption, color = c.text2)
                Row(
                    modifier = Modifier.horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Chip(
                        label = "PC",
                        icon = Icons.Monitor,
                        selected = selectedTarget == Target.PC,
                        onClick = { selectedTarget = Target.PC },
                    )
                    otherPeers.forEach { p ->
                        Chip(
                            label = app.displayNameFor(p.peerId, p.appName),
                            icon = platformIcon(p.platform),
                            selected = selectedTarget == p.peerId,
                            onClick = { selectedTarget = p.peerId },
                        )
                    }
                    Chip(
                        label = "All (${otherPeers.size + 1})",
                        icon = Icons.Radio,
                        selected = selectedTarget == Target.ALL,
                        onClick = { selectedTarget = Target.ALL },
                    )
                }
            }
        }

        item {
            val activePaths = ConnektClient.connection.paths.filter { it.healthy }
            val hasUsb = activePaths.any { it.group == "usb" }
            val hasLan = activePaths.any { it.group == "lan" }
            val pathBanner = when {
                hasUsb && hasLan -> "USB + Wi-Fi connected (Multipath parallel + Auto-Resume)"
                hasUsb -> "USB connected (Connect Wi-Fi too for parallel boost)"
                hasLan -> "Wi-Fi connected (Plug USB too for parallel boost)"
                else -> "Waiting for connection..."
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(c.surface2)
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(8.dp)
                        .clip(CircleShape)
                        .background(
                            when {
                                hasUsb && hasLan -> Color(0xFF10B981)
                                hasUsb -> Color(0xFF3B82F6)
                                hasLan -> Color(0xFF10B981)
                                else -> c.text3
                            },
                        ),
                )
                Text(
                    text = pathBanner,
                    style = ConnektType.monoXs,
                    color = c.text2,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                PrimaryButton(
                    text = if (canSend) "Send a File" else "Choose target",
                    icon = Icons.Send,
                    enabled = progress == null && canSend,
                    modifier = Modifier.weight(1f),
                    onClick = { filePicker(selectedTarget) },
                )
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(12.dp))
                        .background(if (progress == null && canSend) c.surface2 else c.surface2.copy(alpha = 0.5f))
                        .border(1.dp, c.border, RoundedCornerShape(12.dp))
                        .clickable(enabled = progress == null && canSend) {
                            val resolved = deliveryTarget(selectedTarget, otherPeers) ?: return@clickable
                            app.sendTestFileDrop(
                                sizeMb = 32,
                                target = resolved,
                                targetLabel = app.displayNameFor(resolved),
                                onDone = onNotify,
                            )
                        }
                        .padding(horizontal = 14.dp, vertical = 14.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = "32 MB Test",
                        style = ConnektType.label,
                        color = if (progress == null && canSend) c.accentText else c.text3,
                    )
                }
            }
        }

        if (progress != null) {
            item {
                SegmentedFileProgressCard(progress = progress)
            }
        }

        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Recent", style = ConnektType.heading, color = c.text1, modifier = Modifier.weight(1f))
                Text("Download/Connekt/", style = ConnektType.monoXs, color = c.text3)
            }
        }

        if (items.isEmpty()) {
            item {
                Text(
                    text = "No files yet. Tap Send a File above, or drop a file from PC Web Apps.",
                    style = ConnektType.bodySm,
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
private fun SegmentedFileProgressCard(progress: FileDropProgress) {
    val c = ConnektTheme.colors
    val usbDone = Color(0xFF3B82F6)
    val usbActive = Color(0xFF93C5FD)
    val lanDone = Color(0xFF10B981)
    val lanActive = Color(0xFF6EE7B7)
    val resumedColor = Color(0xFFA855F7)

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
                style = ConnektType.monoXs,
                color = c.text1,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Spacer(Modifier.width(8.dp))
            Text(
                text = "${progress.rateLabel} ${(progress.fraction * 100).toInt()}%",
                style = ConnektType.monoXs,
                color = c.accentText,
            )
            if (progress.onCancel != null) {
                Spacer(Modifier.width(8.dp))
                Text(
                    text = "Cancel",
                    style = ConnektType.monoXs,
                    color = c.danger,
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .background(c.surface2)
                        .clickable { progress.onCancel.invoke() }
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                )
            }
        }

        // Multi-threaded downloader style 0%-100% segmented progress bar.
        if (progress.segments.isNotEmpty() && progress.totalBytes > 0L) {
            val totalF = progress.totalBytes.toFloat()
            Canvas(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(10.dp)
                    .clip(RoundedCornerShape(99.dp))
                    .background(c.border),
            ) {
                val w = size.width
                val h = size.height
                for (seg in progress.segments) {
                    val left = ((seg.start.toFloat() / totalF) * w).coerceIn(0f, w)
                    val right = ((seg.end.toFloat() / totalF) * w).coerceIn(left, w)
                    val segWidth = (right - left).coerceAtLeast(1.5f)
                    val color = when (seg.state) {
                        FileSegmentState.RESUMED -> resumedColor
                        FileSegmentState.DONE -> when (seg.transport) {
                            "usb" -> usbDone
                            "lan" -> lanDone
                            else -> c.accent
                        }
                        FileSegmentState.ACTIVE -> when (seg.transport) {
                            "usb" -> usbActive
                            "lan" -> lanActive
                            else -> c.accent.copy(alpha = 0.55f)
                        }
                    }
                    drawRect(
                        color = color,
                        topLeft = Offset(left, 0f),
                        size = Size(segWidth, h),
                    )
                }
            }
        } else {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(10.dp)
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

        // Live per-path stats legend (USB / Wi-Fi / Resumed).
        val usbStats = progress.byPath["usb"]
        val lanStats = progress.byPath["lan"]
        if (usbStats != null || lanStats != null || progress.resumedBytes > 0L) {
            Row(
                modifier = Modifier.horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (progress.resumedBytes > 0L) {
                    PathLegendPill(
                        color = resumedColor,
                        text = "Resumed ${DemoApp.formatBytes(progress.resumedBytes)}",
                    )
                }
                if (usbStats != null) {
                    val mbps = String.format(Locale.US, "%.1f MB/s", usbStats.bytesPerSec / (1024.0 * 1024.0))
                    PathLegendPill(
                        color = usbDone,
                        text = "USB ${DemoApp.formatBytes(usbStats.bytes)} ($mbps)",
                    )
                }
                if (lanStats != null) {
                    val mbps = String.format(Locale.US, "%.1f MB/s", lanStats.bytesPerSec / (1024.0 * 1024.0))
                    PathLegendPill(
                        color = lanDone,
                        text = "Wi-Fi ${DemoApp.formatBytes(lanStats.bytes)} ($mbps)",
                    )
                }
            }
        }
    }
}

@Composable
private fun PathLegendPill(color: Color, text: String) {
    val c = ConnektTheme.colors
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        modifier = Modifier
            .clip(RoundedCornerShape(99.dp))
            .background(c.surface2)
            .padding(horizontal = 8.dp, vertical = 3.dp),
    ) {
        Box(
            modifier = Modifier
                .size(7.dp)
                .clip(CircleShape)
                .background(color),
        )
        Text(text = text, style = ConnektType.monoXs, color = c.text2)
    }
}

@Composable
private fun FileDropRow(item: FileDropItem, onOpen: () -> Unit) {
    val c = ConnektTheme.colors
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
    val baseSub = if (isOut) {
        "To ${item.peerLabel} | ${DemoApp.formatBytes(item.bytes)}"
    } else {
        "From ${item.peerLabel} | ${DemoApp.formatBytes(item.bytes)}"
    }
    val sub = if (item.pathSummary.isNotBlank()) "$baseSub | ${item.pathSummary}" else baseSub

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
            Text(badgeText, style = ConnektType.tag.copy(fontWeight = FontWeight.Bold), color = badgeTint)
        }
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                text = item.filename,
                style = ConnektType.monoSm,
                color = c.text1,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(sub, style = ConnektType.monoXs, color = c.text2, maxLines = 1)
        }
        if (!isOut && item.contentUri.isNotEmpty()) {
            Box(
                modifier = Modifier
                    .clip(RoundedCornerShape(8.dp))
                    .background(c.surface2)
                    .clickable(onClick = onOpen)
                    .padding(horizontal = 12.dp, vertical = 7.dp),
            ) {
                Text("Open", style = ConnektType.caption, color = c.text1)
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
    val c = ConnektTheme.colors
    val ctx = LocalContext.current
    val otherPeers = peers.filter { it.peerId != ConnektClient.peerId }
    var selectedTarget by rememberSaveable { mutableStateOf(Target.PC) }
    val canSend = deliveryTarget(selectedTarget, otherPeers) != null
    val videoPicker = rememberDocumentPicker("video/*", onNotify) { uri, target ->
        app.startVideoBroadcast(
            uri = uri,
            targets = listOf(target),
            targetLabel = app.displayNameFor(target),
            onError = onNotify,
        )
    }

    // Broadcaster-only local MediaPlayer + TextureView state (receiver never touches MediaPlayer).
    var textureView by remember { mutableStateOf<TextureView?>(null) }
    var surfaceTexture by remember { mutableStateOf<SurfaceTexture?>(null) }
    var activePlayer by remember { mutableStateOf<MediaPlayer?>(null) }
    val preparedFlag = remember(state.sessionId) { AtomicBoolean(false) }
    val forceEmitFlag = remember(state.sessionId) { AtomicBoolean(true) }
    var isPrepared by remember(state.sessionId) { mutableStateOf(false) }
    var isPaused by remember(state.sessionId) { mutableStateOf(false) }
    var localPosMs by remember(state.sessionId) { mutableIntStateOf(0) }
    var localDurMs by remember(state.sessionId) { mutableIntStateOf(0) }
    var localW by remember(state.sessionId) { mutableIntStateOf(0) }
    var localH by remember(state.sessionId) { mutableIntStateOf(0) }
    var isScrubbing by remember(state.sessionId) { mutableStateOf(false) }

    val isBroadcasting = state.role == VideoStreamRole.BROADCASTING && state.localUri != null

    DisposableEffect(state.sessionId, isBroadcasting, surfaceTexture) {
        val uri = state.localUri
        val st = surfaceTexture
        var mp: MediaPlayer? = null
        var surface: Surface? = null
        preparedFlag.set(false)
        isPrepared = false
        if (isBroadcasting && st != null) {
            runCatching {
                val s = Surface(st)
                surface = s
                val player = MediaPlayer()
                mp = player // Dispose even if setDataSource or prepareAsync throws.
                player.setSurface(s)
                player.setDataSource(ctx, uri)
                player.setOnPreparedListener { p ->
                    preparedFlag.set(true)
                    isPrepared = true
                    localDurMs = runCatching { p.duration.coerceAtLeast(0) }.getOrDefault(0)
                    localW = runCatching { p.videoWidth }.getOrDefault(0)
                    localH = runCatching { p.videoHeight }.getOrDefault(0)
                    isPaused = false
                    forceEmitFlag.set(true)
                    runCatching { p.start() }
                }
                player.setOnSeekCompleteListener {
                    forceEmitFlag.set(true)
                }
                player.setOnCompletionListener {
                    isPaused = true
                    forceEmitFlag.set(true)
                }
                player.setOnErrorListener { _, what, extra ->
                    if (app.videoStreamState.value.sessionId == state.sessionId) {
                        onNotify("Cannot play video ($what, $extra)")
                        app.clearVideoStream()
                    }
                    true
                }
                player.prepareAsync()
                activePlayer = player
            }.onFailure { err ->
                onNotify("Cannot play video: ${err.message}")
                app.clearVideoStream()
            }
        }
        onDispose {
            preparedFlag.set(false)
            isPrepared = false
            activePlayer = null
            mp?.let { p ->
                runCatching { p.reset() }
                runCatching { p.release() }
            }
            surface?.let { s -> runCatching { s.release() } }
        }
    }

    // Live frame capture loop for Phone broadcaster: captures what is currently playing/scrubbed on TextureView.
    LaunchedEffect(state.sessionId, isBroadcasting, isPrepared, textureView) {
        val tv = textureView ?: return@LaunchedEffect
        if (!isBroadcasting || !isPrepared) return@LaunchedEffect
        val sid = state.sessionId
        while (state.role == VideoStreamRole.BROADCASTING && state.sessionId == sid && preparedFlag.get()) {
            val p = activePlayer
            if (p != null && preparedFlag.get()) {
                val playingNow = runCatching { p.isPlaying }.getOrDefault(false)
                val pos = runCatching { p.currentPosition.coerceAtLeast(0) }.getOrDefault(localPosMs)
                val dur = runCatching { p.duration.coerceAtLeast(0) }.getOrDefault(localDurMs)
                if (!isScrubbing) localPosMs = pos
                if (dur > 0) localDurMs = dur
                val shouldEmit = playingNow || forceEmitFlag.getAndSet(false)
                if (shouldEmit && tv.isAvailable && tv.width > 0 && tv.height > 0) {
                    val srcW = if (localW > 0) localW else tv.width
                    val srcH = if (localH > 0) localH else tv.height
                    val maxEdge = 640
                    val scale = minOf(1f, maxEdge.toFloat() / maxOf(srcW, srcH).toFloat())
                    val cw = (srcW * scale).toInt().coerceAtLeast(16)
                    val ch = (srcH * scale).toInt().coerceAtLeast(16)
                    val bmp = runCatching { tv.getBitmap(cw, ch) }.getOrNull()
                    if (bmp != null) {
                        val jpeg = try {
                            withContext(Dispatchers.Default) {
                                val out = ByteArrayOutputStream(32 * 1024)
                                bmp.compress(Bitmap.CompressFormat.JPEG, 72, out)
                                out.toByteArray()
                            }
                        } finally {
                            bmp.recycle()
                        }
                        app.pushBroadcastFrame(sid, jpeg, pos, dur, srcW, srcH)
                    }
                }
            }
            delay(45L)
        }
    }

    val aspectW = if (isBroadcasting && localW > 0) localW else state.videoWidth
    val aspectH = if (isBroadcasting && localH > 0) localH else state.videoHeight
    val aspect = if (aspectW > 0 && aspectH > 0) {
        (aspectW.toFloat() / aspectH.toFloat()).coerceIn(0.55f, 2.4f)
    } else {
        16f / 9f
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
                    style = ConnektType.label,
                    color = c.text2,
                    modifier = Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(c.surface2)
                        .clickable(onClick = onBack)
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                )
                Text("/  Video Stream", style = ConnektType.heading, color = c.text1)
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
                when (state.role) {
                    VideoStreamRole.RECEIVING -> {
                        val bmp = state.frame
                        if (bmp != null) {
                            Image(
                                bitmap = bmp.asImageBitmap(),
                                contentDescription = "Live video stream",
                                contentScale = ContentScale.Fit,
                                modifier = Modifier.fillMaxSize(),
                            )
                        } else {
                            Text("Connecting live stream...", style = ConnektType.bodySm, color = c.text3)
                        }
                    }

                    VideoStreamRole.BROADCASTING -> {
                        AndroidView(
                            modifier = Modifier.fillMaxSize(),
                            factory = { viewCtx ->
                                TextureView(viewCtx).apply {
                                    textureView = this
                                    surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                        override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                                            surfaceTexture = st
                                        }

                                        override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) {}

                                        override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                                            surfaceTexture = null
                                            return true
                                        }

                                        override fun onSurfaceTextureUpdated(st: SurfaceTexture) {}
                                    }
                                }
                            },
                        )
                    }

                    VideoStreamRole.IDLE -> {
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.padding(20.dp),
                        ) {
                            LcIcon(Icons.Play, tint = c.text3, size = 26.dp)
                            Text(
                                text = "Play on PC or pick a local video to stream live.",
                                style = ConnektType.bodySm,
                                color = c.text3,
                            )
                        }
                    }
                }
            }
        }

        if (state.role == VideoStreamRole.RECEIVING) {
            item {
                val frac = if (state.durationMs > 0) {
                    (state.positionMs.toFloat() / state.durationMs.toFloat()).coerceIn(0f, 1f)
                } else {
                    1f
                }
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(c.surface)
                        .border(1.dp, c.border, RoundedCornerShape(14.dp))
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Box(modifier = Modifier.size(8.dp).clip(CircleShape).background(c.accent))
                        Text("LIVE", style = ConnektType.monoXs, color = c.accentText)
                        Text(
                            text = state.filename,
                            style = ConnektType.monoSm,
                            color = c.text1,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                    }
                    Text(
                        text = String.format(
                            Locale.US,
                            "From %s | %s / %s | %.0f fps | %.1f MB/s",
                            state.peerLabel,
                            fmtTimeMs(state.positionMs),
                            fmtTimeMs(state.durationMs),
                            state.fps,
                            state.mbps,
                        ),
                        style = ConnektType.monoXs,
                        color = c.text2,
                        maxLines = 1,
                    )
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
                                .fillMaxWidth(frac.coerceIn(0.01f, 1f))
                                .background(c.accent),
                        )
                    }
                }
            }
        }

        if (state.role == VideoStreamRole.BROADCASTING) {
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
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(c.accentSubtle)
                                .clickable {
                                    val p = activePlayer ?: return@clickable
                                    if (!preparedFlag.get()) return@clickable
                                    runCatching {
                                        if (p.isPlaying) {
                                            p.pause()
                                            isPaused = true
                                        } else {
                                            p.start()
                                            isPaused = false
                                        }
                                        forceEmitFlag.set(true)
                                    }
                                }
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                        ) {
                            Text(if (isPaused) "Play" else "Pause", style = ConnektType.caption, color = c.accentText)
                        }
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(8.dp))
                                .background(c.surface2)
                                .clickable { app.clearVideoStream() }
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                        ) {
                            Text("Stop", style = ConnektType.caption, color = c.text1)
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = state.filename,
                                style = ConnektType.monoSm,
                                color = c.text1,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = String.format(
                                    Locale.US,
                                    "LIVE -> %s | %s / %s | %.0f fps",
                                    state.peerLabel,
                                    fmtTimeMs(localPosMs),
                                    fmtTimeMs(localDurMs),
                                    state.fps,
                                ),
                                style = ConnektType.monoXs,
                                color = c.text2,
                                maxLines = 1,
                            )
                        }
                    }
                    if (localDurMs > 0) {
                        Slider(
                            value = localPosMs.toFloat().coerceIn(0f, localDurMs.toFloat()),
                            onValueChange = { next ->
                                isScrubbing = true
                                localPosMs = next.toInt()
                                val p = activePlayer
                                if (p != null && preparedFlag.get()) {
                                    runCatching { p.seekTo(localPosMs) }
                                    forceEmitFlag.set(true)
                                }
                            },
                            onValueChangeFinished = {
                                isScrubbing = false
                                forceEmitFlag.set(true)
                            },
                            valueRange = 0f..localDurMs.toFloat(),
                            colors = SliderDefaults.colors(
                                thumbColor = c.accent,
                                activeTrackColor = c.accent,
                                inactiveTrackColor = c.border,
                            ),
                        )
                    }
                }
            }
        }

        if (state.role == VideoStreamRole.IDLE) {
            item {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Stream live to", style = ConnektType.caption, color = c.text2)
                    Row(
                        modifier = Modifier.horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Chip(
                            label = "PC",
                            icon = Icons.Monitor,
                            selected = selectedTarget == Target.PC,
                            onClick = { selectedTarget = Target.PC },
                        )
                        otherPeers.forEach { p ->
                            Chip(
                                label = app.displayNameFor(p.peerId, p.appName),
                                icon = platformIcon(p.platform),
                                selected = selectedTarget == p.peerId,
                                onClick = { selectedTarget = p.peerId },
                            )
                        }
                        Chip(
                            label = "All (${otherPeers.size + 1})",
                            icon = Icons.Radio,
                            selected = selectedTarget == Target.ALL,
                            onClick = { selectedTarget = Target.ALL },
                        )
                    }
                }
            }

            item {
                PrimaryButton(
                    text = if (canSend) "Stream a Video" else "Choose an online target",
                    enabled = canSend,
                    icon = Icons.Play,
                    modifier = Modifier.fillMaxWidth(),
                    onClick = { videoPicker(selectedTarget) },
                )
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
