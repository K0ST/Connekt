package com.adbcom.sdk

/**
 * Configuration options for [AdbcomClient].
 */
data class AdbcomConfig(
    /** Enable default ADB reverse loopback transport (`127.0.0.1:<adbReversePort>`). */
    val enableAdb: Boolean = true,
    /** Loopback port forwarded by PC via `adb reverse`. Must match PC `AdbConfig.device_reverse_port`. */
    val adbReversePort: Int = 19527,
    /** Optional custom app display name reported in HELLO. Defaults to application label. */
    val appName: String? = null,
    /** Optional custom reconnect max backoff in milliseconds. */
    val maxReconnectDelayMs: Long = 5_000L,
    /** Handshake timeout in milliseconds. */
    val handshakeTimeoutMs: Long = 5_000L,
    /** Default request timeout in milliseconds. */
    val defaultRequestTimeoutMs: Long = 5_000L,
    /** Socket read timeout in milliseconds to detect half-open connections. */
    val readTimeoutMs: Int = 35_000,
    /** Pluggable logger for SDK diagnostics. */
    val logger: AdbcomLogger = AndroidAdbcomLogger,
)
