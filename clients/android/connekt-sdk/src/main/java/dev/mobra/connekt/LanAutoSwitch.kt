package dev.mobra.connekt

/**
 * Policy controlling how [ConnektClient] uses PC LAN WebSocket URLs received during USB handshakes
 * or stored in the local LAN cache when `enableLan = true`.
 */
enum class LanAutoSwitch {
    /** Do not auto-connect LAN from USB hints; connect only via explicit `lanServerUrl` or `transports.connectLan()`. */
    OFF,

    /** Cache PC LAN URLs received over USB, and connect over Wi-Fi only when ADB is disconnected. */
    ON_USB_DISCONNECT,

    /** Keep LAN WebSocket connected in hot-standby alongside ADB for 0ms seamless failover on USB unplug. */
    HOT_STANDBY,
}
