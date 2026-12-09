package dev.mobra.connekt.internal

import android.content.ContentProvider
import android.content.ContentValues
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.LanConfig
import dev.mobra.connekt.PairingConfig
import dev.mobra.connekt.PairingMode
import dev.mobra.connekt.Transport

/**
 * Automatic zero-code initializer invoked by Android during process startup.
 *
 * Applications may customize or disable auto-initialization via `<meta-data>` entries:
 * - `dev.mobra.connekt.auto_init` (boolean, default `true`)
 * - `dev.mobra.connekt.app_id` (string, optional)
 * - `dev.mobra.connekt.transports` (string, optional comma-separated `usb,lan`, `lan,usb`, `usb`, `lan`)
 * - `dev.mobra.connekt.lan_url` (string, optional explicit LAN URL)
 */
class ConnektInitProvider : ContentProvider() {
    override fun onCreate(): Boolean {
        val ctx = context?.applicationContext ?: return false
        val meta = runCatching {
            @Suppress("DEPRECATION")
            ctx.packageManager.getApplicationInfo(ctx.packageName, PackageManager.GET_META_DATA)
                .metaData
        }.getOrNull()

        val autoInit = meta?.getBoolean(META_AUTO_INIT, true) ?: true
        if (!autoInit) return true

        @Suppress("DEPRECATION")
        val appId = meta?.get(META_APP_ID)?.toString()?.trim()?.takeIf { it.isNotEmpty() }
        val transports = meta?.getString(META_TRANSPORTS)?.trim()?.takeIf { it.isNotEmpty() }?.let { raw ->
            raw.split(",").mapNotNull { token ->
                when (token.trim().lowercase()) {
                    "usb" -> Transport.USB
                    "lan" -> Transport.LAN
                    else -> null
                }
            }.distinct().takeIf { it.isNotEmpty() }
        }
        val lanUrl = meta?.getString(META_LAN_URL)?.trim()?.takeIf { it.isNotEmpty() }
        val allowLan = transports == null || Transport.LAN in transports
        val pairing = if (allowLan && lanUrl != null && lanUrl.startsWith("ws://", ignoreCase = true)) {
            PairingConfig(mode = PairingMode.OPTIONAL)
        } else {
            null
        }

        val config = ConnektConfig(
            appId = appId,
            transports = transports,
            lan = if (allowLan && lanUrl != null) LanConfig(url = lanUrl) else null,
            pairing = pairing,
        )
        ConnektClient.initAuto(ctx, config)
        return true
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? = null

    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int = 0

    companion object {
        const val META_AUTO_INIT = "dev.mobra.connekt.auto_init"
        const val META_APP_ID = "dev.mobra.connekt.app_id"
        const val META_TRANSPORTS = "dev.mobra.connekt.transports"
        const val META_LAN_URL = "dev.mobra.connekt.lan_url"
    }
}
