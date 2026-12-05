package dev.mobra.connekt

enum class ErrorCode(val wireName: String) {
    PEER_OFFLINE("PEER_OFFLINE"),
    TIMEOUT("TIMEOUT"),
    NO_HANDLER("NO_HANDLER"),
    HANDLER_ERROR("HANDLER_ERROR"),
    INVALID_REQUEST("INVALID_REQUEST"),
    INTERNAL_ERROR("INTERNAL_ERROR"),
    STREAM_REJECTED("STREAM_REJECTED"),
    STREAM_CANCELLED("STREAM_CANCELLED"),
}

class ConnektException(
    val code: ErrorCode,
    override val message: String,
    cause: Throwable? = null,
) : Exception("[$code] $message", cause)
