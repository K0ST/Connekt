package dev.mobra.connekt

import android.net.Uri
import java.io.File

/**
 * Options for outbound file transfers on a [ConnektChannel].
 *
 * When [maxBytesPerSec] is `null`, the transfer inherits [AdvancedConfig.maxTransferBytesPerSec].
 * Setting [maxBytesPerSec] to `0` disables rate limiting for that transfer; positive values cap
 * outbound throughput in bytes per second.
 */
data class FileSendOptions @JvmOverloads constructor(
    val id: String? = null,
    val name: String? = null,
    val mime: String? = null,
    val timeoutMs: Long = 30_000L,
    val meta: Map<String, String> = emptyMap(),
    val maxBytesPerSec: Long? = null,
    val onProgress: ((FileProgress) -> Unit)? = null,
) {
    init {
        require(timeoutMs > 0L) { "timeoutMs must be positive" }
        if (maxBytesPerSec != null) {
            require(maxBytesPerSec >= 0L) { "maxBytesPerSec must be non-negative" }
        }
    }
}

/** The receiver's final local name (never an absolute path) and verified content. */
data class FileReceipt(val id: String, val name: String, val size: Long, val sha256: String)

/** A group send reports each destination independently, in first-seen order. */
data class FileResult(
    val peerId: String,
    val status: String,
    val receipt: FileReceipt? = null,
    val error: ConnektException? = null,
) {
    companion object {
        const val STATUS_SAVED = "saved"
        const val STATUS_REJECTED = "rejected"
        const val STATUS_CANCELLED = "cancelled"
        const val STATUS_FAILED = "failed"
        const val STATUS_UNCONFIRMED = "unconfirmed"
    }
}

/** Cumulative bytes and live throughput transferred over a physical path group (e.g. "usb", "lan"). */
data class PathTransferStats(
    val bytes: Long,
    val bytesPerSec: Long = 0L,
)

/** State of a contiguous file byte range in [FileProgress.segments]. */
enum class FileSegmentState {
    /** Skipped via automatic resume checkpoint from a prior attempt. */
    RESUMED,
    /** Completed in the current transfer. */
    DONE,
    /** Currently in flight on a path worker. */
    ACTIVE,
}

/** A merged byte interval `[start, end)` tagged with its physical path group and state. */
data class FileSegment(
    val start: Long,
    val end: Long,
    val transport: String,
    val state: FileSegmentState,
)

data class FileProgress @JvmOverloads constructor(
    val peerId: String,
    val stage: String,
    val bytes: Long,
    val totalBytes: Long?,
    val resumedBytes: Long = 0L,
    val byPath: Map<String, PathTransferStats> = emptyMap(),
    val segments: List<FileSegment> = emptyList(),
) {
    private var cancelTarget: (() -> Unit)? = null

    internal fun cancellable(action: () -> Unit) = apply { cancelTarget = action }

    /**
     * Cancel just this peer, including when queued. A retained event stops referring
     * to the transfer once confirmation starts, so a completed save cannot be undone.
     */
    fun cancel() {
        cancelTarget?.invoke()
    }

    companion object {
        /** Transfer is queued locally waiting for an available peer slot. */
        const val STAGE_QUEUED = "queued"

        /**
         * Active byte transfer is in progress. Emitted for active byte transfer in both
         * send and receive directions.
         */
        const val STAGE_SENDING = "sending"

        /** Byte transfer finished; verifying digest and waiting for final save confirmation. */
        const val STAGE_CONFIRMING = "confirming"

        /** Transfer verified and saved at the destination. */
        const val STAGE_SAVED = "saved"
    }
}

/** An offer carries no file data. Choose one local destination or reject it. */
class IncomingFile internal constructor(
    val id: String,
    val src: String,
    val channel: String,
    val name: String,
    val size: Long?,
    val mime: String?,
    val meta: Map<String, String>,
    private val accept: suspend (File?, String?, Long, ((FileProgress) -> Unit)?, Boolean) -> File,
    private val export: suspend (Uri, Long, ((FileProgress) -> Unit)?) -> Uri,
    private val decline: (String) -> Unit,
) {
    /** Save under the app's private filesDir/connekt/inbox directory. */
    suspend fun save(
        maxBytes: Long = Long.MAX_VALUE,
        onProgress: ((FileProgress) -> Unit)? = null,
    ): File = accept(null, null, maxBytes, onProgress, false)

    /**
     * Save under the app's private filesDir/connekt/inbox directory, requiring atomic
     * no-clobber publication of a complete regular file in one step.
     */
    suspend fun saveAtomically(
        maxBytes: Long = Long.MAX_VALUE,
        onProgress: ((FileProgress) -> Unit)? = null,
    ): File = accept(null, null, maxBytes, onProgress, true)

    /** Keep the incoming name or append a suffix when another file already uses it. */
    suspend fun saveTo(
        directory: File,
        maxBytes: Long = Long.MAX_VALUE,
        onProgress: ((FileProgress) -> Unit)? = null,
    ): File = accept(directory, null, maxBytes, onProgress, false)

    /** Save to an exact path. Existing files are never replaced. */
    suspend fun saveAs(
        target: File,
        maxBytes: Long = Long.MAX_VALUE,
        onProgress: ((FileProgress) -> Unit)? = null,
    ): File {
        val path = target.absoluteFile
        return accept(requireNotNull(path.parentFile), path.name, maxBytes, onProgress, false)
    }

    /** Require publication of a complete regular file under an unused name in one step. */
    suspend fun saveToAtomically(
        directory: File,
        maxBytes: Long = Long.MAX_VALUE,
        onProgress: ((FileProgress) -> Unit)? = null,
    ): File = accept(directory, null, maxBytes, onProgress, true)

    /** Require atomic publication at the exact unused File path. */
    suspend fun saveAsAtomically(
        target: File,
        maxBytes: Long = Long.MAX_VALUE,
        onProgress: ((FileProgress) -> Unit)? = null,
    ): File {
        val path = target.absoluteFile
        return accept(requireNotNull(path.parentFile), path.name, maxBytes, onProgress, true)
    }

    /** Verify privately before writing to a user-authorized content URI. */
    suspend fun saveAs(
        target: Uri,
        maxBytes: Long = Long.MAX_VALUE,
        onProgress: ((FileProgress) -> Unit)? = null,
    ): Uri = export(target, maxBytes, onProgress)

    fun reject(reason: String = "Declined") = decline(reason)
}
