package dev.mobra.connekt

/**
 * Standard protocol error codes defined in `docs/protocol.md`.
 */
enum class ErrorCode(val wireName: String) {
    PEER_OFFLINE("PEER_OFFLINE"),
    TIMEOUT("TIMEOUT"),
    NO_HANDLER("NO_HANDLER"),
    HANDLER_ERROR("HANDLER_ERROR"),
    INVALID_REQUEST("INVALID_REQUEST"),
    INTERNAL_ERROR("INTERNAL_ERROR"),
    STREAM_REJECTED("STREAM_REJECTED"),
    STREAM_CANCELLED("STREAM_CANCELLED");

    companion object {
        fun fromWire(value: String?): ErrorCode {
            return entries.firstOrNull { it.wireName == value } ?: INTERNAL_ERROR
        }
    }
}

/**
 * Exception thrown by [ConnektClient] operations.
 */
class ConnektException(
    val code: ErrorCode,
    override val message: String,
    cause: Throwable? = null,
) : Exception("[$code] $message", cause)
