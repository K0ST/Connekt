package dev.mobra.connekt.internal

import android.app.Activity
import android.content.Intent
import android.content.Context
import android.hardware.usb.UsbAccessory
import android.hardware.usb.UsbManager
import android.os.Bundle

/** Entry point chosen by Android's USB accessory dialog. The host app owns its UI. */
class UsbAccessoryActivity : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val usb = getSystemService(Context.USB_SERVICE) as? UsbManager
        @Suppress("DEPRECATION")
        val selected = intent.getParcelableExtra<UsbAccessory>(UsbManager.EXTRA_ACCESSORY)
        if (intent.action == UsbManager.ACTION_USB_ACCESSORY_ATTACHED && selected != null &&
            usb != null && usb.accessoryList?.contains(selected) == true && usb.hasPermission(selected)) {
            packageManager.getLaunchIntentForPackage(packageName)?.let {
                it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                startActivity(it)
            }
        }
        finish()
    }
}
