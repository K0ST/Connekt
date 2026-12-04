package com.adbcom.demo

import android.content.Intent
import android.graphics.Color as AndroidColor
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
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
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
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
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.adbcom.demo.ui.AdbcomBrandMark
import com.adbcom.demo.ui.AdbcomDemoTheme
import com.adbcom.demo.ui.DataStreamTab
import com.adbcom.demo.ui.DemoIcons
import com.adbcom.demo.ui.HairlineDivider
import com.adbcom.demo.ui.InspectorTab
import com.adbcom.demo.ui.InterFontFamily
import com.adbcom.demo.ui.JetBrainsMonoFamily
import com.adbcom.demo.ui.LiveDotLabel
import com.adbcom.demo.ui.LocalStudioPalette
import com.adbcom.demo.ui.MinimalTag
import com.adbcom.demo.ui.OverviewTab
import com.adbcom.demo.ui.PlaygroundTab
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Target
import com.adbcom.sdk.protocol.ConnectionState
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val app = application as DemoApp
        handleLanIntent(intent, app)

        setContent {
            AdbcomDemoRoot(
                app = app,
                onDarkThemeChanged = { dark ->
                    enableEdgeToEdge(
                        statusBarStyle = if (dark) {
                            SystemBarStyle.dark(AndroidColor.TRANSPARENT)
                        } else {
                            SystemBarStyle.light(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT)
                        },
                        navigationBarStyle = if (dark) {
                            SystemBarStyle.dark(AndroidColor.TRANSPARENT)
                        } else {
                            SystemBarStyle.light(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT)
                        },
                    )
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
            app.recordLog(
                direction = LogDirection.SYSTEM,
                channel = "transport",
                peer = "lan",
                summary = "connectLan($url)",
            )
        }
    }
}

private enum class DemoTab(val label: String, val icon: ImageVector) {
    OVERVIEW("Overview", DemoIcons.Overview),
    PLAYGROUND("API", DemoIcons.Playground),
    DATA_STREAM("Bench", DemoIcons.Lab),
    INSPECTOR("Log", DemoIcons.Inspector),
}

@Composable
private fun AdbcomDemoRoot(
    app: DemoApp,
    onDarkThemeChanged: (Boolean) -> Unit,
) {
    var darkTheme by rememberSaveable { mutableStateOf(true) }

    LaunchedEffect(darkTheme) {
        onDarkThemeChanged(darkTheme)
    }

    val state by Adbcom.state.collectAsState()
    val peers by Adbcom.peers.collectAsState()
    val logs by app.logs.collectAsState()
    val toggleEnabled by app.toggleHandlerEnabled.collectAsState()
    val streamRunning by app.streamRunning.collectAsState()
    val streamRateHz by app.streamRateHz.collectAsState()
    val streamSent by app.streamSentCount.collectAsState()
    val streamDropped by app.streamDroppedCount.collectAsState()
    val benchRunning by app.benchRunning.collectAsState()
    val benchHistory by app.benchHistory.collectAsState()

    var selectedTabIndex by rememberSaveable { mutableIntStateOf(0) }
    var playgroundTarget by rememberSaveable { mutableStateOf(Target.PC) }
    val snackbarHostState = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()

    val notify: (String) -> Unit = { msg ->
        scope.launch {
            snackbarHostState.currentSnackbarData?.dismiss()
            snackbarHostState.showSnackbar(msg)
        }
    }

    AdbcomDemoTheme(darkTheme = darkTheme) {
        val p = LocalStudioPalette.current
        Scaffold(
            containerColor = p.bg,
            topBar = {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(p.bg)
                        .statusBarsPadding(),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(54.dp)
                            .padding(start = 20.dp, end = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(9.dp),
                        ) {
                            AdbcomBrandMark(
                                size = 22.dp,
                                surfaceColor = p.bg,
                                primaryStroke = p.textPrimary,
                                secondaryStroke = p.textSecondary,
                            )
                            Text(
                                text = "adbcom",
                                fontFamily = InterFontFamily,
                                fontWeight = FontWeight.SemiBold,
                                fontSize = 15.5.sp,
                                letterSpacing = (-0.4).sp,
                                color = p.textPrimary,
                            )
                            MinimalTag(
                                text = BuildConfig.DEMO_LABEL,
                                emphasized = BuildConfig.DEMO_LABEL == "appA",
                            )
                        }

                        Row(verticalAlignment = Alignment.CenterVertically) {
                            val (statusLabel, dotColor) = when (val s = state) {
                                is ConnectionState.Connected -> s.activeTransport.wireName.uppercase() to p.ok
                                is ConnectionState.Connecting -> "WAIT" to p.warn
                                is ConnectionState.Disconnected -> "OFF" to p.err
                            }
                            LiveDotLabel(label = statusLabel, dotColor = dotColor)
                            Spacer(Modifier.width(6.dp))
                            IconButton(onClick = { darkTheme = !darkTheme }) {
                                Icon(
                                    imageVector = if (darkTheme) DemoIcons.Sun else DemoIcons.Moon,
                                    contentDescription = "Toggle theme",
                                    tint = p.textSecondary,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                        }
                    }
                    HairlineDivider()
                }
            },
            snackbarHost = { SnackbarHost(snackbarHostState) },
            bottomBar = {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(p.surface)
                        .navigationBarsPadding(),
                ) {
                    HairlineDivider()
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(58.dp)
                            .padding(horizontal = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        DemoTab.entries.forEachIndexed { index, tab ->
                            val selected = selectedTabIndex == index
                            val tint = if (selected) p.textPrimary else p.textMuted
                            val interaction = remember { MutableInteractionSource() }
                            Column(
                                modifier = Modifier
                                    .weight(1f)
                                    .clickable(
                                        interactionSource = interaction,
                                        indication = null,
                                    ) { selectedTabIndex = index }
                                    .padding(vertical = 6.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                Icon(
                                    imageVector = tab.icon,
                                    contentDescription = tab.label,
                                    tint = tint,
                                    modifier = Modifier.size(19.dp),
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(3.dp),
                                ) {
                                    Text(
                                        text = tab.label,
                                        fontFamily = InterFontFamily,
                                        fontSize = 10.5.sp,
                                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                                        color = tint,
                                    )
                                    if (tab == DemoTab.INSPECTOR && logs.isNotEmpty()) {
                                        Text(
                                            text = if (logs.size > 99) "99+" else logs.size.toString(),
                                            fontFamily = JetBrainsMonoFamily,
                                            fontSize = 9.5.sp,
                                            color = p.textMuted,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            },
        ) { innerPadding ->
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(p.bg)
                    .padding(innerPadding),
            ) {
                when (DemoTab.entries[selectedTabIndex]) {
                    DemoTab.OVERVIEW -> OverviewTab(
                        app = app,
                        state = state,
                        peers = peers,
                        onNotify = notify,
                        onSelectPeerForPlayground = { peerId ->
                            playgroundTarget = peerId
                            selectedTabIndex = DemoTab.PLAYGROUND.ordinal
                            notify("Target: $peerId")
                        },
                    )
                    DemoTab.PLAYGROUND -> PlaygroundTab(
                        app = app,
                        peers = peers,
                        selectedTarget = playgroundTarget,
                        onTargetSelected = { playgroundTarget = it },
                        toggleHandlerEnabled = toggleEnabled,
                        onNotify = notify,
                    )
                    DemoTab.DATA_STREAM -> DataStreamTab(
                        app = app,
                        peers = peers,
                        benchRunning = benchRunning,
                        benchHistory = benchHistory,
                        streamRunning = streamRunning,
                        streamRateHz = streamRateHz,
                        streamSentCount = streamSent,
                        streamDroppedCount = streamDropped,
                        onNotify = notify,
                    )
                    DemoTab.INSPECTOR -> InspectorTab(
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
