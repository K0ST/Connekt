package dev.mobra.connekt.internal

import android.system.ErrnoException
import android.system.OsConstants
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import kotlinx.coroutines.CancellationException
import org.json.JSONObject
import java.io.IOException
import java.util.Collections

internal const val MAX_FILE_REQUEST_BYTES = 16 * 1024

// Android's JSONObject escapes every slash. Remove only the optional JSON escape,
// keeping pairs of backslashes intact, including a literal backslash before a slash.
internal fun fileRequestBytes(json: String): ByteArray {
    val compact = if ("\\/" !in json) json else buildString(json.length) {
        var i = 0
        while (i < json.length) {
            val c = json[i++]
            if (c == '\\' && i < json.length) {
                if (json[i] != '/') append(c)
                append(json[i++])
            } else append(c)
        }
    }
    return compact.toByteArray().also {
        require(it.size <= MAX_FILE_REQUEST_BYTES) { "File request exceeds 16384 bytes" }
    }
}

internal val storageCodes = setOf(
    ErrorCode.PERMISSION_DENIED, ErrorCode.INSUFFICIENT_STORAGE,
    ErrorCode.DESTINATION_UNAVAILABLE, ErrorCode.STORAGE_UNSUPPORTED,
).map { it.wireName }.toSet()

internal fun storageFailure(code: ErrorCode): Nothing = throw ConnektException(code, code.wireName)

internal fun storageCode(error: Throwable): ErrorCode? {
    if (error is ConnektException) return error.code.takeIf { it.wireName in storageCodes }
    if (error is SecurityException) return ErrorCode.PERMISSION_DENIED
    if (error is UnsupportedOperationException) return ErrorCode.STORAGE_UNSUPPORTED
    if (error is ErrnoException) {
        return when (error.errno) {
            OsConstants.ENOSPC, OsConstants.EDQUOT -> ErrorCode.INSUFFICIENT_STORAGE
            OsConstants.EPERM, OsConstants.EACCES, OsConstants.EROFS -> ErrorCode.PERMISSION_DENIED
            OsConstants.ENOSYS, OsConstants.EOPNOTSUPP -> ErrorCode.STORAGE_UNSUPPORTED
            else -> ErrorCode.DESTINATION_UNAVAILABLE
        }
    }
    if (error is IOException) {
        error.cause?.let { storageCode(it) }?.let { return it }
        // Some document providers omit the original errno when crossing process boundaries.
        return when {
            error.message.orEmpty().contains("ENOSPC") || error.message.orEmpty().contains("EDQUOT") ->
                ErrorCode.INSUFFICIENT_STORAGE
            error.message.orEmpty().contains("EACCES") || error.message.orEmpty().contains("EPERM") ->
                ErrorCode.PERMISSION_DENIED
            else -> ErrorCode.DESTINATION_UNAVAILABLE
        }
    }
    return null
}

internal inline fun <T> withFileStorageErrors(block: () -> T): T = try {
    block()
} catch (e: CancellationException) {
    throw e
} catch (e: ConnektException) {
    throw e
} catch (e: Exception) {
    val code = storageCode(e) ?: ErrorCode.DESTINATION_UNAVAILABLE
    throw ConnektException(code, code.wireName, e)
}

// Count the compact UTF-8 representation, without Android JSONObject's optional
// escaping of forward slashes. Quotes and the two braces are included.
private fun quotedSize(value: String): Int {
    require(value.length <= 8192)
    var bytes = 2 + value.encodeToByteArray(throwOnInvalidSequence = true).size
    for (c in value) bytes += when (c) {
        '"', '\\', '\b', '\u000c', '\n', '\r', '\t' -> 1
        in '\u0000'..'\u001f' -> 5
        else -> 0
    }
    return bytes
}

internal fun validateFileMeta(values: Map<*, *>): Map<String, String> {
    val copy = linkedMapOf<String, String>()
    var size = 2
    for ((key, value) in values) {
        require(key is String && value is String) { "File metadata must contain strings" }
        size += quotedSize(key) + quotedSize(value) + if (copy.isEmpty()) 1 else 2
        require(size <= 8192) { "File metadata exceeds 8192 bytes" }
        copy[key] = value
    }
    return Collections.unmodifiableMap(copy)
}

internal fun JSONObject.fileMeta(): Map<String, String> {
    if (!has("meta")) return emptyMap()
    val fields = getJSONObject("meta")
    return validateFileMeta(fields.keys().asSequence().associateWith { fields.get(it) })
}
