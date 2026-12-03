package com.adbcom.demo

import android.content.Intent
import android.graphics.Color as AndroidColor
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Build
import androidx.compose.material.icons.rounded.Home
import androidx.compose.material.icons.rounded.Menu
import androidx.compose.material.icons.rounded.Send
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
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
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.adbcom.demo.ui.AdbcomDemoTheme
import com.adbcom.demo.ui.DataStreamTab
import com.adbcom.demo.ui.InspectorTab
import com.adbcom.demo.ui.OverviewTab
import com.adbcom.demo.ui.PlaygroundTab
import com.adbcom.demo.ui.SemanticColors
import com.adbcom.demo.ui.StatusPill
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
                summary = "Connecting LAN WS via intent: $url",
            )
        }
    }
}

private enum class DemoTab(val label: String, val icon: ImageVector) {
    OVERVIEW("Overview", Icons.Rounded.Home),
    PLAYGROUND("Playground", Icons.Rounded.Send),
    DATA_STREAM("Stream & Lab", Icons.Rounded.Build),
    INSPECTOR("Inspector", Icons.Rounded.Menu),
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AdbcomDemoRoot(
    app: DemoApp,
    onDarkThemeChanged: (Boolean) -> Unit,
) {
    val systemDark = isSystemInDarkTheme()
    var darkOverride by rememberSaveable { mutableStateOf<Boolean?>(null) }
    val darkTheme = darkOverride ?: systemDark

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
        Scaffold(
            topBar = {
                TopAppBar(
                    title = {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(
                                text = "adbcom",
                                fontWeight = FontWeight.Bold,
                                fontFamily = FontFamily.Monospace,
                            )
                            Surface(
                                shape = RoundedCornerShape(8.dp),
                                color = MaterialTheme.colorScheme.primaryContainer,
                            ) {
                                Text(
                                    text = BuildConfig.DEMO_LABEL,
                                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                                    color = MaterialTheme.colorScheme.onPrimaryContainer,
                                    fontSize = 11.sp,
                                    fontWeight = FontWeight.Bold,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                        }
                    },
                    actions = {
                        val (pillLabel, pillColor) = when (val s = state) {
                            is ConnectionState.Connected -> s.activeTransport.wireName.uppercase() to SemanticColors.Emerald
                            is ConnectionState.Connecting -> "WAIT" to SemanticColors.Amber
                            is ConnectionState.Disconnected -> "OFF" to SemanticColors.Rose
                        }
                        StatusPill(label = pillLabel, color = pillColor)
                        TextButton(onClick = { darkOverride = !darkTheme }) {
                            Text(if (darkTheme) "Light" else "Dark")
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = MaterialTheme.colorScheme.surface,
                    ),
                )
            },
            snackbarHost = { SnackbarHost(snackbarHostState) },
            bottomBar = {
                NavigationBar {
                    DemoTab.entries.forEachIndexed { index, tab ->
                        NavigationBarItem(
                            selected = selectedTabIndex == index,
                            onClick = { selectedTabIndex = index },
                            icon = {
                                if (tab == DemoTab.INSPECTOR && logs.isNotEmpty()) {
                                    BadgedBox(
                                        badge = {
                                            Badge {
                                                Text(if (logs.size > 99) "99+" else logs.size.toString())
                                            }
                                        },
                                    ) {
                                        Icon(tab.icon, contentDescription = tab.label)
                                    }
                                } else {
                                    Icon(tab.icon, contentDescription = tab.label)
                                }
                            },
                            label = { Text(tab.label, maxLines = 1) },
                        )
                    }
                }
            },
        ) { innerPadding ->
            Box(
                modifier = Modifier
                    .fillMaxSize()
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
                            notify("Target switched to $peerId")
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
                            notify("Cleared inspector log")
                        },
                    )
                }
            }
        }
    }
}
