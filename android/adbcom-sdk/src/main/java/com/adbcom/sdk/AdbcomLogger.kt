package com.adbcom.sdk

import android.util.Log

/**
 * Pluggable logger interface for transparent diagnostics in `adbcom-sdk`.
 */
interface AdbcomLogger {
    fun debug(tag: String, message: String)
    fun info(tag: String, message: String)
    fun warn(tag: String, message: String, throwable: Throwable? = null)
}

/**
 * Default Android [Log]-backed logger implementation.
 */
object AndroidAdbcomLogger : AdbcomLogger {
    override fun debug(tag: String, message: String) {
        Log.d(tag, message)
    }

    override fun info(tag: String, message: String) {
        Log.i(tag, message)
    }

    override fun warn(tag: String, message: String, throwable: Throwable?) {
        if (throwable != null) {
            Log.w(tag, message, throwable)
        } else {
            Log.w(tag, message)
        }
    }
}

/**
 * Silent logger useful for unit tests or quiet builds.
 */
object NoopAdbcomLogger : AdbcomLogger {
    override fun debug(tag: String, message: String) = Unit
    override fun info(tag: String, message: String) = Unit
    override fun warn(tag: String, message: String, throwable: Throwable?) = Unit
}
