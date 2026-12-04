package com.adbcom.demo.ui

import android.content.Intent
import android.net.Uri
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
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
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
import com.adbcom.demo.DemoApp
import com.adbcom.demo.FileDropItem
import com.adbcom.demo.FileDropProgress
import com.adbcom.demo.MiniAppScene
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.PeerInfo
import java.util.Locale

@Composable
fun AppsTab(
    app: DemoApp,
    peers: List<PeerInfo>,
    activeScene: MiniAppScene,
    fileDropItems: List<FileDropItem>,
    fileDropProgress: FileDropProgress?,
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
            PlannedAppCard(
                icon = Icons.Play,
                iconBg = c.infoBg,
                iconTint = c.info,
                title = "Video Stream",
                subtitle = "Live video playback from PC",
            )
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
