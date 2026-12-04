package com.adbcom.demo

import android.content.Intent
import android.graphics.Color as AndroidColor
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.adbcom.demo.ui.AdbComDemoTheme
import com.adbcom.demo.ui.AdbComLogo
import com.adbcom.demo.ui.AdbComTheme
import com.adbcom.demo.ui.AdbComType
import com.adbcom.demo.ui.AppsTab
import com.adbcom.demo.ui.DataStreamTab
import com.adbcom.demo.ui.Divider
import com.adbcom.demo.ui.IconAction
import com.adbcom.demo.ui.Icons
import com.adbcom.demo.ui.InspectorTab
import com.adbcom.demo.ui.LcIcon
import com.adbcom.demo.ui.OverviewTab
import com.adbcom.demo.ui.PlaygroundTab
import com.adbcom.demo.ui.Tag
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val app = application as DemoApp
        handleLanIntent(intent, app)

        setContent {
            AdbComRoot(
                app = app,
                onDarkThemeChanged = { dark ->
                    val style = if (dark) {
                        SystemBarStyle.dark(AndroidColor.TRANSPARENT)
                    } else {
                        SystemBarStyle.light(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT)
                    }
                    enableEdgeToEdge(statusBarStyle = style, navigationBarStyle = style)
                },
            )
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleLanIntent(intent, application as DemoApp)
    }

    // Allow passing `--es lan_url ws://10.0.2.2:9527/ws` via `adb shell am start` for automated testing.
    private fun handleLanIntent(intent: Intent?, app: DemoApp) {
        intent?.getStringExtra("lan_url")?.takeIf { it.isNotBlank() }?.let { url ->
            Adbcom.transports.connectLan(url)
            app.recordLog(LogDirection.SYSTEM, "transport", "lan", "connectLan($url)")
        }
    }
}

private enum class Destination(val label: String, val icon: Int) {
    CONNECT("Hub", Icons.Network),
    APPS("Apps", Icons.Apps),
    BENCH("Bench", Icons.Gauge),
    API("API", Icons.Braces),
    LOGS("Logs", Icons.Logs),
}

@Composable
private fun AdbComRoot(app: DemoApp, onDarkThemeChanged: (Boolean) -> Unit) {
    val systemDark = isSystemInDarkTheme()
    var darkTheme by rememberSaveable { mutableStateOf(systemDark) }
    LaunchedEffect(darkTheme) {
        app.reportCurrentTheme(darkTheme)
        onDarkThemeChanged(darkTheme)
    }

    val state by Adbcom.state.collectAsState()
    val peers by Adbcom.peers.collectAsState()
    val logs by app.logs.collectAsState()
    val pulses by app.trafficPulses.collectAsState()
    val hubFeed by app.hubFeed.collectAsState()
    val hubSubChannel by app.hubSubChannel.collectAsState()
    val streamRunning by app.streamRunning.collectAsState()
    val streamRateHz by app.streamRateHz.collectAsState()
    val streamTarget by app.streamTarget.collectAsState()
    val streamSent by app.streamSentCount.collectAsState()
    val liveEventsOut by app.liveEventsOut.collectAsState()
    val liveEventsRx by app.liveEventsRx.collectAsState()
    val benchRunning by app.benchRunning.collectAsState()
    val benchHistory by app.benchHistory.collectAsState()
    val continuousBench by app.continuousBench.collectAsState()
    val sceneSync by app.sceneSync.collectAsState()
    val themeSync by app.themeSync.collectAsState()
    val fileDropItems by app.fileDropItems.collectAsState()
    val fileDropProgress by app.fileDropProgress.collectAsState()
    val videoStreamState by app.videoStreamState.collectAsState()

    var tab by rememberSaveable { mutableIntStateOf(0) }
    var activeScene by rememberSaveable { mutableStateOf(MiniAppScene.HOME) }
    var hubTarget by rememberSaveable { mutableStateOf(Target.PC) }
    val snackbar = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    val notify: (String) -> Unit = { msg ->
        scope.launch {
            snackbar.currentSnackbarData?.dismiss()
            snackbar.showSnackbar(msg)
        }
    }

    val exitActiveScene: () -> Unit = {
        if (activeScene != MiniAppScene.HOME) {
            app.clearVideoStream()
            activeScene = MiniAppScene.HOME
            app.broadcastScene(MiniAppScene.HOME)
        }
    }

    BackHandler(enabled = tab == Destination.APPS.ordinal && activeScene != MiniAppScene.HOME) {
        exitActiveScene()
    }

    LaunchedEffect(sceneSync?.nonce) {
        val ev = sceneSync ?: return@LaunchedEffect
        if (ev.scene == MiniAppScene.HOME) {
            app.clearVideoStream()
            activeScene = MiniAppScene.HOME
        } else {
            if (ev.scene != activeScene) {
                app.clearVideoStream()
            }
            tab = Destination.APPS.ordinal
            activeScene = ev.scene
            notify("Synced from ${ev.from}: ${ev.scene.label}")
        }
    }

    LaunchedEffect(themeSync?.nonce) {
        val ev = themeSync ?: return@LaunchedEffect
        if (darkTheme != ev.dark) {
            darkTheme = ev.dark
            notify("Theme synced: ${if (ev.dark) "Dark" else "Light"} (${ev.from})")
        }
    }

    AdbComDemoTheme(darkTheme = darkTheme) {
        val c = AdbComTheme.colors
        Scaffold(
            containerColor = c.bg,
            snackbarHost = { SnackbarHost(snackbar) },
            topBar = {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(c.bg)
                        .statusBarsPadding(),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(56.dp)
                            .padding(start = 16.dp, end = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        AdbComLogo(markSize = 22.dp)
                        Spacer(Modifier.width(10.dp))
                        Tag(BuildConfig.DEMO_NAME)
                        Spacer(Modifier.weight(1f))
                        IconAction(
                            icon = if (darkTheme) Icons.Sun else Icons.Moon,
                            contentDescription = "Toggle theme across all devices",
                            onClick = {
                                val next = !darkTheme
                                darkTheme = next
                                app.broadcastTheme(next)
                            },
                        )
                    }
                }
            },
            bottomBar = {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(c.surface)
                        .navigationBarsPadding(),
                ) {
                    Divider()
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(64.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Destination.entries.forEachIndexed { index, dest ->
                            NavItem(
                                dest = dest,
                                selected = tab == index,
                                onClick = {
                                    if (tab == Destination.APPS.ordinal && index != Destination.APPS.ordinal && activeScene == MiniAppScene.VIDEO_STREAM) {
                                        exitActiveScene()
                                    }
                                    tab = index
                                },
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                }
            },
        ) { padding ->
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(c.bg)
                    .padding(padding),
            ) {
                when (Destination.entries[tab]) {
                    Destination.CONNECT -> OverviewTab(
                        app = app,
                        state = state,
                        peers = peers,
                        pulses = pulses,
                        hubFeed = hubFeed,
                        hubSubChannel = hubSubChannel,
                        selectedTarget = hubTarget,
                        onSelectTarget = { hubTarget = it },
                        onNotify = notify,
                    )
                    Destination.APPS -> AppsTab(
                        app = app,
                        peers = peers,
                        activeScene = activeScene,
                        fileDropItems = fileDropItems,
                        fileDropProgress = fileDropProgress,
                        videoStreamState = videoStreamState,
                        onOpenScene = { next ->
                            if (next == MiniAppScene.HOME || activeScene == MiniAppScene.VIDEO_STREAM || next == MiniAppScene.VIDEO_STREAM) {
                                app.clearVideoStream()
                            }
                            activeScene = next
                            app.broadcastScene(next)
                        },
                        onNotify = notify,
                    )
                    Destination.BENCH -> DataStreamTab(
                        app = app,
                        peers = peers,
                        benchRunning = benchRunning,
                        benchHistory = benchHistory,
                        continuousBench = continuousBench,
                        streamRunning = streamRunning,
                        streamRateHz = streamRateHz,
                        streamTarget = streamTarget,
                        streamSentCount = streamSent,
                        liveEventsOut = liveEventsOut,
                        liveEventsRx = liveEventsRx,
                        onNotify = notify,
                    )
                    Destination.API -> PlaygroundTab(
                        onNotify = notify,
                    )
                    Destination.LOGS -> InspectorTab(
                        logs = logs,
                        onClear = {
                            app.clearLogs()
                            notify("Log cleared")
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun NavItem(dest: Destination, selected: Boolean, onClick: () -> Unit, modifier: Modifier = Modifier) {
    val c = AdbComTheme.colors
    val pill by animateColorAsState(if (selected) c.accentSubtle else c.surface, label = "navPill")
    Column(
        modifier = modifier
            .clickable(interactionSource = remember { MutableInteractionSource() }, indication = null, onClick = onClick)
            .padding(vertical = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Box(
            modifier = Modifier
                .size(width = 56.dp, height = 30.dp)
                .clip(RoundedCornerShape(15.dp))
                .background(pill),
            contentAlignment = Alignment.Center,
        ) {
            LcIcon(dest.icon, tint = if (selected) c.accentText else c.text3, size = 20.dp, contentDescription = dest.label)
        }
        Text(
            text = dest.label,
            style = AdbComType.nav,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            color = if (selected) c.text1 else c.text3,
        )
    }
}
