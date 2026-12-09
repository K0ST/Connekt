package dev.mobra.connekt.internal

import android.system.OsConstants
import java.io.File

internal object NativeExclusiveRename {
    private val available = try {
        System.loadLibrary("connekt_rename")
        true
    } catch (_: UnsatisfiedLinkError) {
        false
    }

    private external fun rename(source: ByteArray, target: ByteArray): Int

    fun move(source: File, target: File): Int = if (available) {
        rename((source.absolutePath + '\u0000').toByteArray(), (target.absolutePath + '\u0000').toByteArray())
    } else OsConstants.ENOSYS
}
