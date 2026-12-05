package com.connekt.sdk

/**
 * Cancellable handle returned when registering message or request handlers.
 */
fun interface Subscription {
    /** Unregisters the associated listener or handler. Safe to call multiple times. */
    fun cancel()
}
