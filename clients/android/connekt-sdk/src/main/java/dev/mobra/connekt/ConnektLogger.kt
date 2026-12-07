package dev.mobra.connekt

import android.util.Log

/**
 * Pluggable logger interface for transparent diagnostics in `connekt-client`.
 */
interface ConnektLogger {
    fun debug(tag: String, message: String)
    fun info(tag: String, message: String)
    fun warn(tag: String, message: String, throwable: Throwable? = null)
}

/**
 * Default Android [Log]-backed logger implementation.
 */
object AndroidConnektLogger : ConnektLogger {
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
object NoopConnektLogger : ConnektLogger {
    override fun debug(tag: String, message: String) = Unit
    override fun info(tag: String, message: String) = Unit
    override fun warn(tag: String, message: String, throwable: Throwable?) = Unit
}
