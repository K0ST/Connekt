package dev.mobra.connekt.internal

import android.content.ContentProvider
import android.content.ContentValues
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektConfig

/**
 * Automatic zero-code initializer invoked by Android during process startup.
 *
 * Applications may customize or disable auto-initialization via `<meta-data>` entries:
 * - `dev.mobra.connekt.auto_init` (boolean, default `true`)
 * - `dev.mobra.connekt.app_id` (string, optional)
 * - `dev.mobra.connekt.adb_reverse_port` (integer, derived from app ID or `19527` when omitted)
 * - `dev.mobra.connekt.enable_lan` (boolean, default `false`)
 * - `dev.mobra.connekt.lan_url` (string, optional)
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

        val appId = meta?.get(META_APP_ID)?.toString()?.trim()?.takeIf { it.isNotEmpty() }
        val reversePort = meta?.takeIf { it.containsKey(META_ADB_REVERSE_PORT) }
            ?.getInt(META_ADB_REVERSE_PORT)?.takeIf { it in 1..65535 }
        val enableLan = meta?.getBoolean(META_ENABLE_LAN, false) ?: false
        val lanUrl = meta?.getString(META_LAN_URL)?.takeIf { it.isNotBlank() }

        val config = ConnektConfig(
            enableAdb = true,
            appId = appId,
            adbReversePort = reversePort,
            enableLan = enableLan || lanUrl != null,
            lanServerUrl = lanUrl,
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
        const val META_ADB_REVERSE_PORT = "dev.mobra.connekt.adb_reverse_port"
        const val META_ENABLE_LAN = "dev.mobra.connekt.enable_lan"
        const val META_LAN_URL = "dev.mobra.connekt.lan_url"
    }
}
