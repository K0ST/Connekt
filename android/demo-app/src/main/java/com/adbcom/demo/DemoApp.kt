package com.adbcom.demo

import android.app.Application
import android.os.Build
import com.adbcom.sdk.Adbcom
import com.adbcom.sdk.Payload
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

class DemoApp : Application() {
    private val _logs = MutableStateFlow<List<String>>(emptyList())
    val logs: StateFlow<List<String>> = _logs.asStateFlow()

    override fun onCreate() {
        super.onCreate()
        Adbcom.init(this) {
            enableAdb = true
            adbReversePort = 19527
            appName = "Adbcom Demo (${BuildConfig.DEMO_LABEL})"
        }

        appendLog("Initialized as ${Adbcom.peerId} (${BuildConfig.DEMO_LABEL})")

        // Log all incoming unidirectional DATA messages.
        Adbcom.onAnyMessage { msg ->
            appendLog("[DATA] from=${msg.src} ch=${msg.channel} body=${msg.text}")
        }

        // Demo RPC 1: echo back payload with this app's flavor prefix.
        Adbcom.channel("echo").onRequest { req ->
            appendLog("[REQ:echo] from=${req.src} body=${req.text}")
            Payload.of("${BuildConfig.DEMO_LABEL}-echo:${req.text}")
        }

        // Demo RPC 2: return live Android device & app metadata.
        Adbcom.channel("device_info").onRequest { req ->
            appendLog("[REQ:device_info] from=${req.src}")
            val json = JSONObject().apply {
                put("label", BuildConfig.DEMO_LABEL)
                put("peer_id", Adbcom.peerId)
                put("package_name", packageName)
                put("model", Build.MODEL)
                put("sdk_int", Build.VERSION.SDK_INT)
            }.toString()
            Payload.of(json)
        }

        // Demo RPC 3: peer-to-peer relay test calling `echo` on another peer through PC Hub.
        Adbcom.channel("relay_test").onRequest { req ->
            val obj = JSONObject(req.text)
            val target = obj.getString("target")
            val text = obj.optString("text", "ping-from-${BuildConfig.DEMO_LABEL}")
            appendLog("[REQ:relay_test] calling $target with '$text'")
            val peerResp = Adbcom.channel("echo").request(text, to = target, timeoutMs = 4_000L)
            appendLog("[REQ:relay_test] got '${peerResp.text}' from $target")
            peerResp
        }

        // Demo RPC 4: trigger pushing a unidirectional DATA log back to PC.
        Adbcom.channel("trigger_log").onRequest { req ->
            Adbcom.channel("log").send("${BuildConfig.DEMO_LABEL}:${req.text}")
            appendLog("[REQ:trigger_log] pushed DATA to pc")
            Payload.of("ok")
        }
    }

    fun appendLog(line: String) {
        val ts = SimpleDateFormat("HH:mm:ss.SSS", Locale.US).format(Date())
        val current = _logs.value
        _logs.value = (current + "[$ts] $line").takeLast(100)
    }
}
