package com.adbcom.sdk

data class AdbcomConfig(
    val enableAdb: Boolean = true,
    val adbReversePort: Int = 19527,
    val appName: String? = null,
    val maxReconnectDelayMs: Long = 5_000L,
    val handshakeTimeoutMs: Long = 5_000L,
    val defaultRequestTimeoutMs: Long = 5_000L,
)
