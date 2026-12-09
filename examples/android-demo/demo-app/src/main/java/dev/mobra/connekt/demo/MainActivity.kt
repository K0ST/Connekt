package dev.mobra.connekt.demo

import android.content.Intent
import android.graphics.Color as AndroidColor
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import dev.mobra.connekt.demo.ui.API_LANG_WIRES
import dev.mobra.connekt.demo.ui.ConnektDemoTheme
import dev.mobra.connekt.demo.ui.ConnektLogo
import dev.mobra.connekt.demo.ui.ConnektTheme
import dev.mobra.connekt.demo.ui.ConnektType
import dev.mobra.connekt.demo.ui.AppsTab
import dev.mobra.connekt.demo.ui.DataStreamTab
import dev.mobra.connekt.demo.ui.Divider
import dev.mobra.connekt.demo.ui.IconAction
import dev.mobra.connekt.demo.ui.Icons
import dev.mobra.connekt.demo.ui.InspectorTab
import dev.mobra.connekt.demo.ui.LcIcon
import dev.mobra.connekt.demo.ui.OverviewTab
import dev.mobra.connekt.demo.ui.PlaygroundTab
import dev.mobra.connekt.demo.ui.QrConnectDialog
import dev.mobra.connekt.demo.ui.Tag
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.Target
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.TransportKind
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val app = application as DemoApp
        handleLanIntent(intent, app)

        setContent {
            ConnektRoot(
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

    // Allow passing `--es lan_url ws://...`, `--es pair_code ...`, `--ez pair_approval true`,
    // `--ez forget_all_hubs true`, or `--ez clear_lan_cache true` via `adb shell am start` for testing.
    private fun handleLanIntent(intent: Intent?, app: DemoApp) {
        if (intent?.getBooleanExtra("forget_all_hubs", false) == true) {
            ConnektClient.transports.pairedHubIds().forEach { id ->
                ConnektClient.transports.forgetHub(id)
            }
            app.recordLog(LogDirection.SYSTEM, "pairing", "lan", "Forgot all paired Hubs")
        }
        if (intent?.getBooleanExtra("clear_lan_cache", false) == true) {
            ConnektClient.transports.clearLanCache()
            app.recordLog(LogDirection.SYSTEM, "transport", "lan", "Cleared cached LAN URLs")
        }
        intent?.getStringExtra("pair_code")?.takeIf { it.isNotBlank() }?.let { raw ->
            kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.IO).launch {
                runCatching { ConnektClient.pairWithCode(raw) }
                    .onSuccess { paired ->
                        android.util.Log.i("ConnektDemoPair", "PAIR_OK method=${paired.method} hub=${paired.hubId}")
                        app.recordLog(LogDirection.SYSTEM, "pairing", "lan", "Intent paired (${paired.method}) hub=${paired.hubId.take(12)}")
                    }
                    .onFailure { err ->
                        android.util.Log.e("ConnektDemoPair", "PAIR_ERR ${err.message}")
                        app.recordLog(LogDirection.ERROR, "pairing", "lan", "Intent pair failed: ${err.message}")
                    }
            }
        }
        if (intent?.getBooleanExtra("pair_approval", false) == true) {
            kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.IO).launch {
                runCatching {
                    val hubs = ConnektClient.discoverHubs(3_000L)
                    val target = hubs.firstOrNull { it.supportsApproval }
                        ?: error("No approval-capable Hub discovered (found=${hubs.size})")
                    ConnektClient.requestPairing(
                        hub = target,
                        onVerificationCode = { sas ->
                            android.util.Log.i("ConnektDemoPair", "PAIR_SAS code=$sas hub=${target.hubId}")
                            app.recordLog(LogDirection.SYSTEM, "pairing", "lan", "Approval SAS=$sas")
                        },
                    )
                }.onSuccess { paired ->
                    android.util.Log.i("ConnektDemoPair", "PAIR_OK method=${paired.method} hub=${paired.hubId}")
                    app.recordLog(LogDirection.SYSTEM, "pairing", "lan", "Intent approved hub=${paired.hubId.take(12)}")
                }.onFailure { err ->
                    android.util.Log.e("ConnektDemoPair", "PAIR_ERR ${err.message}")
                    app.recordLog(LogDirection.ERROR, "pairing", "lan", "Intent approval failed: ${err.message}")
                }
            }
        }
        intent?.getStringExtra("lan_url")?.takeIf { it.isNotBlank() }?.let { url ->
            ConnektClient.transports.connectLan(url)
            app.recordLog(LogDirection.SYSTEM, "transport", "lan", "connectLan($url)")
        }
    }
}

private enum class Destination(val wireId: String, val label: String, val icon: Int) {
    CONNECT("hub", "Hub", Icons.Network),
    APPS("apps", "Apps", Icons.Apps),
    BENCH("bench", "Bench", Icons.Gauge),
    API("api", "API", Icons.Braces),
    LOGS("logs", "Logs", Icons.Logs),
}

@Composable
private fun ConnektRoot(app: DemoApp, onDarkThemeChanged: (Boolean) -> Unit) {
    val systemDark = isSystemInDarkTheme()
    var darkTheme by rememberSaveable { mutableStateOf(systemDark) }
    LaunchedEffect(darkTheme) {
        app.reportCurrentTheme(darkTheme)
        onDarkThemeChanged(darkTheme)
    }

    val myName by app.myName.collectAsState()
    val state by ConnektClient.state.collectAsState()
    val peers by ConnektClient.peers.collectAsState()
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
    val inboundBench by app.inboundBench.collectAsState()
    val navSync by app.navSync.collectAsState()
    val sceneSync by app.sceneSync.collectAsState()
    val themeSync by app.themeSync.collectAsState()
    val fileDropItems by app.fileDropItems.collectAsState()
    val fileDropProgress by app.fileDropProgress.collectAsState()
    val videoStreamState by app.videoStreamState.collectAsState()
    val arenaState by app.arenaState.collectAsState()
    val pongState by app.pongState.collectAsState()

    var tab by rememberSaveable { mutableIntStateOf(0) }
    var activeScene by rememberSaveable { mutableStateOf(MiniAppScene.HOME) }
    var benchModeIdx by rememberSaveable { mutableIntStateOf(0) }
    var apiLangIdx by rememberSaveable { mutableIntStateOf(0) }
    var hubTarget by rememberSaveable { mutableStateOf(Target.PC) }
    val snackbar = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    val notify: (String) -> Unit = { msg ->
        scope.launch {
            snackbar.currentSnackbarData?.dismiss()
            snackbar.showSnackbar(msg)
        }
    }

    fun benchWire(): String = if (benchModeIdx == 1) "events" else "throughput"
    fun apiLangWire(): String = API_LANG_WIRES.getOrElse(apiLangIdx) { "kotlin" }

    LaunchedEffect(tab, activeScene, benchModeIdx, apiLangIdx) {
        app.reportNavState(Destination.entries[tab].wireId, activeScene, benchWire(), apiLangWire())
    }

    val exitActiveScene: () -> Unit = {
        if (activeScene != MiniAppScene.HOME) {
            app.clearVideoStream()
            activeScene = MiniAppScene.HOME
            app.broadcastNavSync(tab = "apps", scene = MiniAppScene.HOME, benchMode = benchWire(), apiLang = apiLangWire())
        }
    }

    BackHandler(enabled = tab == Destination.APPS.ordinal && activeScene != MiniAppScene.HOME) {
        exitActiveScene()
    }

    // Silent full cross-device sync (tab, Apps scene, Bench mode, API language). Zero toasts!
    LaunchedEffect(navSync?.nonce) {
        val ev = navSync ?: return@LaunchedEffect
        val targetDest = ev.tab?.let { wire -> Destination.entries.firstOrNull { it.wireId == wire } }
        if (targetDest != null) {
            if (tab == Destination.APPS.ordinal && targetDest != Destination.APPS && activeScene == MiniAppScene.VIDEO_STREAM) {
                app.clearVideoStream()
            }
            tab = targetDest.ordinal
        } else if (ev.scene != null && ev.scene != MiniAppScene.HOME) {
            tab = Destination.APPS.ordinal
        }
        ev.scene?.let { sc ->
            if (sc == MiniAppScene.HOME || sc != activeScene) {
                app.clearVideoStream()
            }
            activeScene = sc
        }
        ev.benchMode?.let { bm ->
            val nextIdx = if (bm == "events") 1 else 0
            if (nextIdx != benchModeIdx) {
                if (nextIdx == 0) app.stopLiveStream() else app.stopContinuousBenchmark()
                benchModeIdx = nextIdx
            }
        }
        ev.apiLang?.let { lg ->
            val idx = API_LANG_WIRES.indexOf(lg)
            if (idx >= 0) apiLangIdx = idx
        }
    }

    // Incoming video stream auto-opens Video Stream scene silently.
    LaunchedEffect(sceneSync?.nonce) {
        val ev = sceneSync ?: return@LaunchedEffect
        tab = Destination.APPS.ordinal
        activeScene = ev.scene
    }

    // Silent cross-device theme sync. Zero toasts!
    LaunchedEffect(themeSync?.nonce) {
        val ev = themeSync ?: return@LaunchedEffect
        if (darkTheme != ev.dark) {
            darkTheme = ev.dark
        }
    }

    // Automatic USB <-> Wi-Fi failover Toast notification (Demo-level UX observing SDK state).
    val ctx = LocalContext.current
    var prevActiveTransport by remember { mutableStateOf<TransportKind?>(null) }
    LaunchedEffect(state) {
        val active = (state as? ConnectionState.Connected)?.activeTransport
        val prev = prevActiveTransport
        if (active != null && active != prev) {
            when {
                (prev == TransportKind.ADB || prev == TransportKind.AOA) && active == TransportKind.LAN -> {
                    Toast.makeText(ctx, "USB disconnected, switched to Wi-Fi", Toast.LENGTH_SHORT).show()
                    app.recordLog(LogDirection.SYSTEM, "transport", "lan", "USB disconnected -> switched to Wi-Fi")
                }
                prev == TransportKind.LAN && (active == TransportKind.ADB || active == TransportKind.AOA) -> {
                    Toast.makeText(ctx, "USB connected, switched to USB", Toast.LENGTH_SHORT).show()
                    app.recordLog(LogDirection.SYSTEM, "transport", "adb", "USB connected -> switched to USB")
                }
                prev == null && active == TransportKind.LAN -> {
                    Toast.makeText(ctx, "Connected to PC over Wi-Fi", Toast.LENGTH_SHORT).show()
                    app.recordLog(LogDirection.SYSTEM, "transport", "lan", "Connected to PC over Wi-Fi")
                }
            }
            prevActiveTransport = active
        }
    }

    var showQrDialog by remember { mutableStateOf(false) }

    ConnektDemoTheme(darkTheme = darkTheme) {
        val c = ConnektTheme.colors
        if (showQrDialog) {
            QrConnectDialog(
                initialUrl = "",
                onDismiss = { showQrDialog = false },
                onConnectUrl = { payload ->
                    showQrDialog = false
                    if (payload.startsWith("ws://") || payload.startsWith("wss://")) {
                        ConnektClient.transports.connectLan(payload)
                        app.recordLog(LogDirection.SYSTEM, "transport", "lan", "QR connectLan($payload)")
                        Toast.makeText(ctx, "Connecting over Wi-Fi...", Toast.LENGTH_SHORT).show()
                    } else {
                        scope.launch {
                            notify("Pairing wirelessly...")
                            runCatching { ConnektClient.pairWithCode(payload) }
                                .onSuccess { paired ->
                                    app.recordLog(
                                        LogDirection.SYSTEM,
                                        "pairing",
                                        "lan",
                                        "Wireless paired (${paired.method}) hub=${paired.hubId.take(12)}",
                                    )
                                    notify("Paired with Hub (${paired.hubId.take(8)})")
                                }
                                .onFailure { err ->
                                    app.recordLog(LogDirection.ERROR, "pairing", "lan", err.message ?: "Pairing failed")
                                    notify(err.message ?: "Pairing failed")
                                }
                        }
                    }
                },
            )
        }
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
                        ConnektLogo(markSize = 22.dp)
                        Spacer(Modifier.width(10.dp))
                        Row(
                            modifier = Modifier
                                .height(20.dp)
                                .clip(RoundedCornerShape(4.dp))
                                .background(c.surface2)
                                .border(1.dp, c.border, RoundedCornerShape(4.dp))
                                .padding(horizontal = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            LcIcon(Icons.PlatformAndroid, tint = c.text2, size = 12.dp)
                            Text(
                                text = "ANDROID \u00B7 ${myName.uppercase()}",
                                style = ConnektType.tag,
                                color = c.text2,
                                maxLines = 1,
                            )
                        }
                        Spacer(Modifier.weight(1f))
                        IconAction(
                            icon = Icons.QrCode,
                            contentDescription = "Scan QR to connect over Wi-Fi",
                            onClick = { showQrDialog = true },
                        )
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
                                    if (tab == Destination.APPS.ordinal && index != Destination.APPS.ordinal && activeScene != MiniAppScene.HOME) {
                                        if (activeScene == MiniAppScene.VIDEO_STREAM) app.clearVideoStream()
                                        activeScene = MiniAppScene.HOME
                                    }
                                    tab = index
                                    app.broadcastNavSync(
                                        tab = dest.wireId,
                                        scene = if (dest == Destination.APPS) activeScene else MiniAppScene.HOME,
                                        benchMode = benchWire(),
                                        apiLang = apiLangWire(),
                                    )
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
                        connectionState = state,
                        peers = peers,
                        activeScene = activeScene,
                        fileDropItems = fileDropItems,
                        fileDropProgress = fileDropProgress,
                        videoStreamState = videoStreamState,
                        arenaState = arenaState,
                        pongState = pongState,
                        onOpenScene = { next ->
                            if (next == MiniAppScene.HOME || activeScene == MiniAppScene.VIDEO_STREAM || next == MiniAppScene.VIDEO_STREAM) {
                                app.clearVideoStream()
                            }
                            activeScene = next
                            app.broadcastNavSync(tab = "apps", scene = next, benchMode = benchWire(), apiLang = apiLangWire())
                        },
                        onNotify = notify,
                    )
                    Destination.BENCH -> DataStreamTab(
                        app = app,
                        myName = myName,
                        peers = peers,
                        benchTab = benchModeIdx,
                        onSelectBenchTab = { next ->
                            benchModeIdx = next
                            app.broadcastNavSync(tab = "bench", scene = MiniAppScene.HOME, benchMode = if (next == 1) "events" else "throughput", apiLang = apiLangWire())
                        },
                        benchRunning = benchRunning,
                        benchHistory = benchHistory,
                        continuousBench = continuousBench,
                        inboundBench = inboundBench,
                        streamRunning = streamRunning,
                        streamRateHz = streamRateHz,
                        streamTarget = streamTarget,
                        streamSentCount = streamSent,
                        liveEventsOut = liveEventsOut,
                        liveEventsRx = liveEventsRx,
                        onNotify = notify,
                    )
                    Destination.API -> PlaygroundTab(
                        langIndex = apiLangIdx,
                        onSelectLang = { next ->
                            apiLangIdx = next
                            app.broadcastNavSync(tab = "api", scene = MiniAppScene.HOME, benchMode = benchWire(), apiLang = API_LANG_WIRES.getOrElse(next) { "kotlin" })
                        },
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
    val c = ConnektTheme.colors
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
            style = ConnektType.nav,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            color = if (selected) c.text1 else c.text3,
        )
    }
}
