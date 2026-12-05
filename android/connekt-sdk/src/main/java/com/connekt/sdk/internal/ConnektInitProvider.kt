package com.connekt.sdk.internal

import android.content.ContentProvider
import android.content.ContentValues
import android.content.pm.PackageManager
import android.database.Cursor
import android.net.Uri
import com.connekt.sdk.ConnektClient
import com.connekt.sdk.ConnektConfig

/**
 * Automatic zero-code initializer invoked by Android during process startup.
 *
 * Applications may customize or disable auto-initialization via `<meta-data>` entries:
 * - `com.connekt.sdk.auto_init` (boolean, default `true`)
 * - `com.connekt.sdk.adb_reverse_port` (integer, default `19527`)
 * - `com.connekt.sdk.enable_lan` (boolean, default `false`)
 * - `com.connekt.sdk.lan_url` (string, optional)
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

        val reversePort = meta?.getInt(META_ADB_REVERSE_PORT, 19527) ?: 19527
        val enableLan = meta?.getBoolean(META_ENABLE_LAN, false) ?: false
        val lanUrl = meta?.getString(META_LAN_URL)?.takeIf { it.isNotBlank() }

        val config = ConnektConfig(
            enableAdb = true,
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
        const val META_AUTO_INIT = "com.connekt.sdk.auto_init"
        const val META_ADB_REVERSE_PORT = "com.connekt.sdk.adb_reverse_port"
        const val META_ENABLE_LAN = "com.connekt.sdk.enable_lan"
        const val META_LAN_URL = "com.connekt.sdk.lan_url"
    }
}
