package dev.mobra.connekt.internal

import android.annotation.SuppressLint
import android.app.ActivityManager
import android.content.Context
import android.os.Build
import android.os.Process
import android.provider.Settings
import java.util.UUID

internal data class LocalIdentity(
    val peerId: String,
    val deviceId: String,
    val packageName: String,
    val appName: String,
    val processName: String,
    val pid: Int,
    val model: String,
    val manufacturer: String,
    val osVersion: String,
)

internal object IdentityStore {
    private const val PREF_NAME = "connekt_sdk_identity"
    private const val KEY_CLIENT_ID = "client_id"

    @SuppressLint("HardwareIds")
    @Synchronized
    fun load(context: Context, customAppName: String?): LocalIdentity {
        val appContext = context.applicationContext
        val prefs = appContext.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        val clientId = prefs.getString(KEY_CLIENT_ID, null) ?: run {
            val generated = UUID.randomUUID().toString().replace("-", "").take(8)
            prefs.edit().putString(KEY_CLIENT_ID, generated).apply()
            generated
        }

        val androidId = runCatching {
            Settings.Secure.getString(appContext.contentResolver, Settings.Secure.ANDROID_ID)
        }.getOrNull()?.takeIf { it.isNotBlank() }
        val deviceId = androidId ?: "dev-$clientId"

        val pkg = appContext.packageName
        val pid = Process.myPid()
        val processName = resolveProcessName(appContext, pid) ?: pkg
        val peerId = if (processName != pkg && processName.startsWith("$pkg:")) {
            val suffix = processName.removePrefix("$pkg:")
            "$clientId/$pkg:$suffix"
        } else {
            "$clientId/$pkg"
        }

        val resolvedAppName = customAppName ?: runCatching {
            appContext.applicationInfo.loadLabel(appContext.packageManager)?.toString()
        }.getOrNull()?.takeIf { it.isNotBlank() } ?: pkg

        return LocalIdentity(
            peerId = peerId,
            deviceId = deviceId,
            packageName = pkg,
            appName = resolvedAppName,
            processName = processName,
            pid = pid,
            model = Build.MODEL ?: "Android",
            manufacturer = Build.MANUFACTURER ?: "",
            osVersion = Build.VERSION.RELEASE ?: Build.VERSION.SDK_INT.toString(),
        )
    }

    fun forInstance(identity: LocalIdentity, instanceName: String): LocalIdentity {
        require(instanceName.matches(Regex("[A-Za-z0-9_-]{1,32}"))) {
            "instanceName must contain 1-32 ASCII letters, digits, hyphens or underscores"
        }
        val named = "${identity.peerId}/instance:$instanceName"
        require(named.toByteArray(Charsets.UTF_8).size <= 256) { "Named peer ID exceeds 256 bytes" }
        return identity.copy(peerId = named)
    }

    private fun resolveProcessName(context: Context, pid: Int): String? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            return android.app.Application.getProcessName()
        }
        val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
        return am?.runningAppProcesses?.firstOrNull { it.pid == pid }?.processName
    }
}
