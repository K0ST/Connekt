package com.adbcom.demo

import android.app.Application
import android.os.Build
import com.adbcom.sdk.AdbcomClient
import com.adbcom.sdk.AdbcomConfig
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

class DemoApp : Application() {
    lateinit var client: AdbcomClient
        private set

    private val _logs = MutableStateFlow<List<String>>(emptyList())
    val logs: StateFlow<List<String>> = _logs.asStateFlow()

    override fun onCreate() {
        super.onCreate()
        client = AdbcomClient.init(
            context = this,
            config = AdbcomConfig(
                enableAdb = true,
                adbReversePort = 19527,
                appName = "Adbcom Demo (${BuildConfig.DEMO_LABEL})",
            ),
        )

        appendLog("Initialized as ${client.peerId} (${BuildConfig.DEMO_LABEL})")

        // Log all incoming unidirectional DATA messages.
        client.onAnyMessage { msg ->
            appendLog("[DATA] from=${msg.src} ch=${msg.channel} body=${msg.payloadAsText()}")
        }

        // Demo RPC 1: echo back payload with this app's flavor prefix.
        client.onRequest("echo") { req ->
            val text = req.payloadAsText()
            appendLog("[REQ:echo] from=${req.src} body=$text")
            "${BuildConfig.DEMO_LABEL}-echo:$text".toByteArray(Charsets.UTF_8)
        }

        // Demo RPC 2: return live Android device & app metadata.
        client.onRequest("device_info") { req ->
            appendLog("[REQ:device_info] from=${req.src}")
            JSONObject().apply {
                put("label", BuildConfig.DEMO_LABEL)
                put("peer_id", client.peerId)
                put("package_name", packageName)
                put("model", Build.MODEL)
                put("sdk_int", Build.VERSION.SDK_INT)
            }.toString().toByteArray(Charsets.UTF_8)
        }

        // Demo RPC 3: peer-to-peer relay test.
        // Receives JSON `{"target":"<other_peer_id>","text":"..."}` and calls `request` on that peer!
        client.onRequest("relay_test") { req ->
            val obj = JSONObject(req.payloadAsText())
            val target = obj.getString("target")
            val text = obj.optString("text", "ping-from-${BuildConfig.DEMO_LABEL}")
            appendLog("[REQ:relay_test] calling $target with '$text'")
            val peerResp = client.requestText(target, "echo", text, timeoutMs = 4_000L)
            appendLog("[REQ:relay_test] got '$peerResp' from $target")
            peerResp.toByteArray(Charsets.UTF_8)
        }

        // Demo RPC 4: trigger pushing a unidirectional DATA log back to PC (and verify PC receives it).
        client.onRequest("trigger_log") { req ->
            val text = req.payloadAsText()
            client.sendText(AdbcomClient.PEER_PC, "log", "${BuildConfig.DEMO_LABEL}:$text")
            appendLog("[REQ:trigger_log] pushed DATA to pc")
            "ok".toByteArray(Charsets.UTF_8)
        }
    }

    fun appendLog(line: String) {
        val ts = SimpleDateFormat("HH:mm:ss.SSS", Locale.US).format(Date())
        val current = _logs.value
        _logs.value = (current + "[$ts] $line").takeLast(100)
    }
}
