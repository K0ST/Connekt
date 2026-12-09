package dev.mobra.connekt.transport

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
import android.os.ParcelFileDescriptor
import dev.mobra.connekt.UsbConfig
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.TransportKind
import org.json.JSONObject
import java.io.FileOutputStream
import java.io.IOException

internal class AoaTransportClient(
    private val context: Context,
    private val config: UsbConfig,
) : FrameTransportClient {
    override val kind = TransportKind.AOA
    private val usb get() = context.getSystemService(Context.USB_SERVICE) as? UsbManager
    private fun accessory(manager: UsbManager): UsbAccessory? = manager.accessoryList?.firstOrNull {
        it.manufacturer == config.accessory.manufacturer && it.model == config.accessory.model
    }

    /** Used only after user action. Reconnect attempts never show permission dialogs. */
    fun requestPermission(callback: PendingIntent?): Boolean {
        val manager = usb ?: return false
        val item = accessory(manager) ?: return false
        if (callback != null) {
            manager.requestPermission(item, callback)
        } else if (!manager.hasPermission(item)) {
            val result = Intent("dev.mobra.connekt.USB_PERMISSION").setPackage(context.packageName)
            val flags = if (android.os.Build.VERSION.SDK_INT >= 23) PendingIntent.FLAG_IMMUTABLE else 0
            manager.requestPermission(item, PendingIntent.getBroadcast(context, 0, result, flags))
        }
        return true
    }

    override suspend fun connect(): FrameConnection {
        val manager = usb ?: throw IOException("USB accessories unavailable")
        val item = accessory(manager) ?: throw IOException("No matching USB accessory")
        if (!manager.hasPermission(item)) throw IOException("USB accessory permission required")
        val handle = manager.openAccessory(item) ?: throw IOException("USB accessory busy or detached")
        val stream = object : StreamConnection {
            // Reading a smaller buffer can discard the rest of an Android USB transfer.
            override val input = AccessoryInputStream(ParcelFileDescriptor.AutoCloseInputStream(handle))
            override val output = FileOutputStream(handle.fileDescriptor)
            override fun close() = handle.close()
        }
        return AccessoryFrameConnection(StreamFrameConnection(stream, kind))
    }
}

/** A USB accessory remains attached when the desktop process exits. Confirm each new host open. */
internal class AccessoryFrameConnection(private val link: FrameConnection) : FrameConnection by link {
    override val builtInUsb get() = true
    private var hello: Frame? = null
    private var opening: String? = null
    private var established = false

    override fun writeFrame(frame: Frame) {
        if (frame.type == FrameType.HELLO) hello = frame
        link.writeFrame(frame)
    }

    override fun readFrame(): Frame? {
        while (true) {
            val frame = link.readFrame() ?: return null
            if (frame.type == FrameType.PING && frame.header.isNotEmpty()) {
                val attempt = runCatching { JSONObject(frame.headerAsString()).optString("aoa_open") }.getOrDefault("")
                if (attempt.length in 1..64) {
                    if (established && attempt != opening) throw IOException("Desktop reopened the USB accessory")
                    if (attempt != opening) {
                        val current = hello ?: throw IOException("USB session has no HELLO")
                        val header = JSONObject(current.headerAsString()).put("aoa_open", attempt)
                        link.writeFrame(Frame.withJsonHeader(FrameType.HELLO, header.toString()))
                        opening = attempt
                    }
                    continue
                }
            }
            if (frame.type == FrameType.HELLO_ACK) {
                established = true
                hello = null
            }
            return frame
        }
    }
}
