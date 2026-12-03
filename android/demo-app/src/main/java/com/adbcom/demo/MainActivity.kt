package com.adbcom.demo

import android.app.Activity
import android.os.Bundle
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import com.adbcom.sdk.AdbcomClient
import com.adbcom.sdk.protocol.ConnectionState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch

class MainActivity : Activity() {
    private val uiScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val app = application as DemoApp
        val client = app.client

        // Allow passing `--es lan_url ws://10.0.2.2:9527/ws` via `adb shell am start` for automated testing.
        intent?.getStringExtra("lan_url")?.takeIf { it.isNotBlank() }?.let { url ->
            client.connectLan(url)
            app.appendLog("Connecting LAN WS: $url")
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(36, 36, 36, 36)
        }

        val identityText = TextView(this).apply {
            textSize = 14f
            text = "Instance: ${BuildConfig.DEMO_LABEL}\nPeer ID: ${client.peerId}"
        }
        val stateText = TextView(this).apply {
            textSize = 14f
            setPadding(0, 12, 0, 12)
        }
        val peersText = TextView(this).apply {
            textSize = 13f
            setPadding(0, 8, 0, 16)
        }
        val input = EditText(this).apply {
            hint = "Message payload to send..."
            setText("hello from ${BuildConfig.DEMO_LABEL}")
        }

        val btnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
        }
        val sendPcBtn = Button(this).apply {
            text = "Send -> PC"
            setOnClickListener {
                val text = input.text.toString()
                uiScope.launch {
                    runCatching {
                        client.sendText(AdbcomClient.PEER_PC, "log", text)
                        app.appendLog("Sent DATA to pc: $text")
                    }.onFailure {
                        app.appendLog("Send failed: ${it.message}")
                    }
                }
            }
        }
        val pingOtherBtn = Button(this).apply {
            text = "RPC -> Other App"
            setOnClickListener {
                val text = input.text.toString()
                uiScope.launch {
                    val other = client.peers.value.firstOrNull { it.peerId != client.peerId }
                    if (other == null) {
                        app.appendLog("No other peer online")
                        return@launch
                    }
                    runCatching {
                        val reply = client.requestText(other.peerId, "echo", text)
                        app.appendLog("RPC reply from ${other.peerId}: $reply")
                    }.onFailure {
                        app.appendLog("RPC failed: ${it.message}")
                    }
                }
            }
        }
        btnRow.addView(sendPcBtn)
        btnRow.addView(pingOtherBtn)

        val logText = TextView(this).apply {
            textSize = 12f
            setPadding(0, 16, 0, 0)
        }
        val logScroll = ScrollView(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
            addView(logText)
        }

        root.addView(identityText)
        root.addView(stateText)
        root.addView(peersText)
        root.addView(input)
        root.addView(btnRow)
        root.addView(logScroll)
        setContentView(root)

        uiScope.launch {
            client.connectionState.collect { state ->
                stateText.text = when (state) {
                    is ConnectionState.Disconnected -> "Status: Disconnected"
                    is ConnectionState.Connecting -> "Status: Connecting (waiting for PC Hub)..."
                    is ConnectionState.Connected ->
                        "Status: Connected (${state.activeTransport.wireName}) | links=${state.allTransports.map { it.wireName }}"
                }
            }
        }

        uiScope.launch {
            client.peers.collect { peers ->
                val summary = if (peers.isEmpty()) {
                    "Online Peers: (none)"
                } else {
                    "Online Peers (${peers.size}):\n" + peers.joinToString("\n") { p ->
                        val selfTag = if (p.peerId == client.peerId) " [self]" else ""
                        " - ${p.appName} (${p.peerId}) via ${p.activeTransport.wireName}$selfTag"
                    }
                }
                peersText.text = summary
            }
        }

        uiScope.launch {
            app.logs.collect { lines ->
                logText.text = lines.joinToString("\n")
            }
        }
    }

    override fun onDestroy() {
        uiScope.cancel()
        super.onDestroy()
    }
}
