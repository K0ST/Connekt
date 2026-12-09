package dev.mobra.connekt.filelab

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.hardware.usb.UsbManager
import android.os.Build
import android.net.Uri
import android.os.Bundle
import android.widget.TextView
import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.FileReceipt
import dev.mobra.connekt.FileProgress
import dev.mobra.connekt.LanConfig
import dev.mobra.connekt.PairingConfig
import dev.mobra.connekt.PairingMode
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target
import dev.mobra.connekt.Transport
import dev.mobra.connekt.UsbAccessoryIdentity
import dev.mobra.connekt.UsbConfig
import dev.mobra.connekt.UsbMode
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.StreamConnection
import dev.mobra.connekt.transport.StreamTransportClient
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.InetSocketAddress
import java.net.Socket

/** Private app storage and a dedicated app ID keep this fixture separate from other demos. */
class MainActivity : Activity() {
    private val scope = CoroutineScope(Dispatchers.IO + SupervisorJob())
    private lateinit var client: ConnektClient
    private lateinit var config: ConnektConfig
    private val inbox by lazy { File(filesDir, "test-inbox").apply { mkdirs() } }
    private val defaultInbox by lazy { File(filesDir, "connekt/inbox") }
    private val uriInbox by lazy { File(filesDir, "test-uri") }
    private data class Settings(
        val mode: String = "directory",
        val target: String? = null,
        val maxBytes: Long = 1024L * 1024 * 1024,
        val reject: Boolean = false,
        val delayMs: Long = 0,
    )
    @Volatile private var settings = Settings()
    // Large-device runs opt in when launching this debug-only app.
    private val fileLimit by lazy {
        intent.getLongExtra("maxFileBytes", 1L shl 30).also { require(it in 1..(16L shl 30)) }
    }
    @Volatile private var last = JSONObject().put("status", "empty")
    @Volatile private var receivedPathStats = JSONObject().put("status", "empty")
    @Volatile private var sentPathStats = JSONObject().put("status", "empty")

    private fun FileProgress.pathStats(name: String) = JSONObject()
        .put("status", "ok").put("name", name).put("stage", stage).put("bytes", bytes)
        .put("usb", byPath["usb"]?.bytes ?: 0L).put("lan", byPath["lan"]?.bytes ?: 0L)
        .put("resumed", resumedBytes)

    private fun document(mode: String, name: String): Uri =
        Uri.Builder().scheme("content").authority("$packageName.documents")
            .appendPath(mode).appendPath(checkedName(name)).build()

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        settings = Settings(maxBytes = fileLimit)
        val explicitAdbPort = intent.getIntExtra("adbPort", 0).takeIf { it in 1..65535 }
        val transports = intent.getStringExtra("transports")?.let { raw ->
            raw.split(",").map { it.trim().lowercase() }.filter { it.isNotEmpty() }.map {
                when (it) {
                    "usb" -> Transport.USB
                    "lan" -> Transport.LAN
                    else -> error("Unknown transport: $it")
                }
            }
        }
        val allowUsb = transports == null || Transport.USB in transports
        val allowLan = transports == null || Transport.LAN in transports
        val lanUrl = intent.getStringExtra("lanUrl")?.takeIf { allowLan && it.isNotBlank() }
        val pairingModeExtra = intent.getStringExtra("pairingMode")?.trim()?.lowercase()
        val pairingConfig = if (allowLan) {
            val optional = pairingModeExtra == "optional" || lanUrl?.startsWith("ws://") == true
            if (optional || pairingModeExtra == "required") {
                PairingConfig(mode = if (optional) PairingMode.OPTIONAL else PairingMode.REQUIRED)
            } else {
                null
            }
        } else {
            null
        }
        val usbConfig = if (allowUsb) {
            UsbConfig(
                mode = intent.getStringExtra("androidUsbMode")?.let {
                    UsbMode.valueOf(it.uppercase())
                } ?: UsbMode.AUTO,
                accessory = UsbAccessoryIdentity(
                    manufacturer = intent.getStringExtra("aoaManufacturer") ?: "Connekt",
                    model = intent.getStringExtra("aoaModel") ?: "Connekt Hub",
                ),
            )
        } else {
            null
        }
        config = ConnektConfig(
            appId = intent.getStringExtra("appId") ?: packageName,
            appName = "Connekt File Lab",
            transports = transports,
            lan = lanUrl?.let { LanConfig(url = it) },
            pairing = pairingConfig,
            usb = usbConfig,
            advanced = AdvancedConfig(
                adbReversePort = explicitAdbPort,
                rememberLastLanUrl = false,
            ),
        )
        client = if (intent.getBooleanExtra("checkSingleton", false)) {
            ConnektClient.init(this, config).also { first ->
                check(ConnektClient.init(this) === first)
                check(dev.mobra.connekt.Connekt.init(this) === first)
                check(ConnektClient.init(this, config.copy(advanced = config.advanced)) === first)
                val changed = config.copy(requestTimeoutMs = config.requestTimeoutMs + 1)
                check(runCatching { ConnektClient.init(this, changed) }.exceptionOrNull() is IllegalStateException)
            }
        } else {
            ConnektClient.create(this, config)
        }
        val label = TextView(this).apply { setPadding(48, 80, 48, 48) }
        label.setOnClickListener { requestAccessory() }
        setContentView(label)
        scope.launch(Dispatchers.Main) {
            client.state.collect { label.text = "Connekt File Lab\n\n${client.peerId}\n\n$it" }
        }
        client.channel("lab.files").onFile { file ->
            val s = settings
            last = JSONObject().put("status", "ok").put("id", file.id).put("src", file.src)
                .put("name", file.name).put("mode", s.mode).put("meta", JSONObject(file.meta))
            delay(s.delayMs)
            if (s.reject) file.reject("Lab rejection")
            else {
                val target = s.target ?: file.name
                when (s.mode) {
                    "directory" -> check(file.saveTo(inbox, s.maxBytes) {
                        receivedPathStats = it.pathStats(file.name)
                    }.isFile)
                    "default" -> check(file.save(s.maxBytes).parentFile == defaultInbox.canonicalFile)
                    "file" -> check(file.saveAs(File(inbox, target), s.maxBytes).name == target)
                    else -> {
                        val dest = document(s.mode, target)
                        check(file.saveAs(dest, s.maxBytes) == dest)
                    }
                }
            }
        }
        client.channel("lab.control").onRequest { request ->
            require(request.src == Target.PC)
            val reply = runCatching { command(request.payload.jsonObject()) }
                .getOrElse {
                    android.util.Log.w("ConnektFileLab", "File Lab command failed", it)
                    JSONObject().put("status", "failed")
                        .put("reason", (it as? ConnektException)?.code?.wireName ?: "Lab command failed")
                }
            Payload.of(reply.toString())
        }
        client.channel("lab.stream").onStream { incoming ->
            require(incoming.src == Target.PC)
            val reply = client.channel("lab.stream-echo").openStream()
            try {
                var total = 0L
                incoming.chunks.collect { part ->
                    total += part.bytes.size
                    require(total <= 1024 * 1024)
                    reply.write(part)
                }
            } finally { reply.close() }
        }
        client.channel("lab.message").onMessage { msg ->
            if (msg.src == Target.PC) client.channel("lab.echo").post(msg.payload)
        }
        client.start()
        if (intent.getBooleanExtra("requestAccessory", false)) requestAccessory()
    }

    private fun requestAccessory() {
        val result = Intent(this, AccessoryPermissionResult::class.java)
        val flags = if (Build.VERSION.SDK_INT >= 23) PendingIntent.FLAG_IMMUTABLE else 0
        val callback = PendingIntent.getBroadcast(this, 0, result, flags)
        client.transports.requestUsbAccessoryPermission(callback)
    }

    private suspend fun command(body: JSONObject): JSONObject {
        val response = JSONObject().put("status", "ok")
        when (body.getString("op")) {
            "ping" -> response.put("singletonChecked", intent.getBooleanExtra("checkSingleton", false))
            "pairings" -> response.put("hubIds", JSONArray(client.transports.pairedHubIds()))
            "forget-hub" -> response.put("forgotten", client.transports.forgetHub(body.getString("hubId")))
            "request-pc" -> response.put("echo", client.channel("lab.rpc-echo").request(body.getString("nonce")).text)
            "connection" -> {
                val info = client.connection
                response.put("connection", JSONObject()
                    .put("status", info.status)
                    .put("active", info.active ?: JSONObject.NULL)
                    .put("standby", JSONArray(info.standby))
                    .put("blocked", JSONArray(info.blocked))
                    .put("reason", info.reason))
            }
            "list" -> response.put("names", JSONArray(inbox.list().orEmpty().toList()))
            "path-stats" -> return when (body.getString("direction")) {
                "receive" -> receivedPathStats
                "send" -> sentPathStats
                else -> error("Unknown file direction")
            }
            "last" -> return last
            "configure" -> {
                val mode = body.optString("mode", "directory")
                require(mode in setOf("directory", "default", "file", "uri", "denied", "missing", "full", "unsupported"))
                settings = Settings(
                    mode = mode,
                    target = if (body.isNull("target")) null else checkedName(body.getString("target")),
                    maxBytes = body.optLong("maxBytes", fileLimit).coerceIn(0, fileLimit),
                    reject = body.optBoolean("reject", false),
                    delayMs = body.optLong("delayMs", 0).coerceIn(0, 60_000),
                )
            }
            "send" -> {
                val name = checkedName(body.getString("name"))
                val fields = if (body.has("meta")) body.getJSONObject("meta") else JSONObject()
                val meta = fields.keys().asSequence().associateWith { fields.get(it) as String }
                val from = body.optString("from", "directory")
                require(from in setOf("directory", "default", "uri"))
                val uri = if (from == "uri") document("uri", name) else null
                val file = if (body.has("size")) {
                    require(uri == null)
                    generate(name, body.getLong("size"), body.optInt("seed", 0xa0))
                } else File(if (from == "default") defaultInbox else inbox, name)
                val channel = client.channel("lab.files")
                val id = if (body.isNull("id")) null else body.getString("id")
                val group = body.optJSONArray("to")
                val to = body.optString("to", Target.PC)
                if (group == null && to != Target.ALL) {
                    val receipt = if (uri == null) channel.sendFileTo(to, file, id = id, meta = meta) {
                        sentPathStats = it.pathStats(name)
                    }
                        else channel.sendFileTo(to, uri, id = id, meta = meta)
                    return receipt.json()
                }
                val recipients = group?.let { List(it.length()) { i -> it.getString(i) } }
                val results = when {
                    uri == null && recipients == null -> channel.broadcastFile(file, id = id, meta = meta)
                    uri == null -> channel.sendFileTo(checkNotNull(recipients), file, id = id, meta = meta)
                    recipients == null -> channel.broadcastFile(uri, id = id, meta = meta)
                    else -> channel.sendFileTo(recipients, uri, id = id, meta = meta)
                }
                response.put("status", "done").put("results", JSONArray(results.map {
                    (it.receipt?.json() ?: JSONObject()).put("peerId", it.peerId)
                        .put("status", it.status).put("reason", it.error?.code?.wireName)
                }))
            }
            "cleanup" -> {
                val run = body.getString("run")
                require(run.matches(Regex("[0-9a-f]{8}")))
                val removed = listOf(inbox, cacheDir, defaultInbox, uriInbox).flatMap { it.listFiles().orEmpty().toList() }
                    .count { file ->
                        file.isFile && (file.name.startsWith("$run-") || file.name.startsWith("$run.") ||
                            file.name.startsWith("$run (")) && file.delete()
                    }
                response.put("removed", removed)
            }
            "transport" -> scope.launch {
                // Return the command response on the current link before removing it.
                delay(200)
                if (body.has("usb")) {
                    val port = config.advanced.adbReversePort ?: 19527
                    if (body.getBoolean("usb")) client.transports.register(Loopback(port))
                    else client.transports.remove(TransportKind.ADB)
                }
                if (body.has("lanUrl")) client.transports.connectLan(body.getString("lanUrl"))
                if (!body.optBoolean("lan", true)) client.transports.disconnectLan()
            }
            else -> error("Unknown command")
        }
        return response
    }

    private fun FileReceipt.json() = JSONObject().put("status", "saved").put("id", id)
        .put("size", size).put("sha256", sha256).put("name", name)

    private fun generate(name: String, size: Long, seed: Int): File {
        require(size in 0..fileLimit && seed in 0..255)
        val source = File(cacheDir, name)
        source.outputStream().use { output ->
            val chunk = ByteArray(64 * 1024) { it.toByte() }
            // Tag every chunk so reordering, replay and cross-device mixups change the digest.
            val header = java.nio.ByteBuffer.wrap(chunk).order(java.nio.ByteOrder.BIG_ENDIAN)
            header.put(4, seed.toByte())
            var index = 0
            var left = size
            while (left > 0) {
                header.putInt(0, index++)
                val count = minOf(left, chunk.size.toLong()).toInt()
                output.write(chunk, 0, count)
                left -= count
            }
        }
        return source
    }

    override fun onDestroy() {
        scope.cancel()
        client.stop()
        super.onDestroy()
    }

    private class Loopback(private val port: Int) : StreamTransportClient {
        override val kind = TransportKind.ADB
        override suspend fun connect(): StreamConnection {
            val socket = Socket()
            try {
                socket.tcpNoDelay = true
                socket.soTimeout = 35_000
                socket.connect(InetSocketAddress("127.0.0.1", port), 3_000)
                return object : StreamConnection {
                    override val input = socket.getInputStream()
                    override val output = socket.getOutputStream()
                    override fun close() = socket.close()
                }
            } catch (e: Exception) {
                socket.close()
                throw e
            }
        }
    }
}

/** Android delivers the private permission result even while the system chooser is on top. */
class AccessoryPermissionResult : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val manager = context.getSystemService(Context.USB_SERVICE) as UsbManager
        val allowed = manager.accessoryList?.any { manager.hasPermission(it) } == true
        val result = if (allowed) "USB accessory allowed" else "USB accessory access declined or detached"
        android.util.Log.i("ConnektFileLab", result)
        android.widget.Toast.makeText(context, result, android.widget.Toast.LENGTH_SHORT).show()
    }
}
