package com.adbcom.demo

import android.media.MediaDataSource
import android.os.Build
import androidx.annotation.RequiresApi
import java.io.File
import java.io.FileOutputStream
import java.io.RandomAccessFile
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Progressive disk-backed ring/append buffer feeding Android's native [MediaDataSource].
 *
 * Incoming 64 KiB binary stream chunks are appended sequentially while [MediaPlayer] reads
 * concurrently via [readAt]. If playback catches up to the network write cursor, [readAt]
 * blocks cleanly on a [Condition] until new bytes arrive, EOF is reached, or the stream is
 * aborted.
 */
class StreamingVideoBuffer(
    val file: File,
    val expectedSize: Long,
) {
    private val lock = ReentrantLock()
    private val dataAvailable = lock.newCondition()
    private val writer = FileOutputStream(file)

    @Volatile
    var writtenBytes: Long = 0L
        private set

    @Volatile
    var isEof: Boolean = false
        private set

    @Volatile
    var isAborted: Boolean = false
        private set

    fun append(bytes: ByteArray) {
        if (bytes.isEmpty() || isAborted) return
        writer.write(bytes)
        writer.flush()
        lock.withLock {
            writtenBytes += bytes.size
            dataAvailable.signalAll()
        }
    }

    fun markEof() {
        runCatching {
            writer.flush()
            writer.close()
        }
        lock.withLock {
            isEof = true
            dataAvailable.signalAll()
        }
    }

    fun abort() {
        runCatching { writer.close() }
        lock.withLock {
            isAborted = true
            dataAvailable.signalAll()
        }
    }

    @RequiresApi(Build.VERSION_CODES.M)
    fun createMediaDataSource(): MediaDataSource {
        val raf = RandomAccessFile(file, "r")
        return object : MediaDataSource() {
            override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
                if (size <= 0) return 0
                if (position < 0) return -1
                val available: Long = lock.withLock {
                    while (!isAborted && !isEof && writtenBytes <= position) {
                        dataAvailable.await(200, TimeUnit.MILLISECONDS)
                    }
                    if (isAborted) return -1
                    if (position >= writtenBytes && isEof) return -1
                    writtenBytes - position
                }
                val toRead = minOf(size.toLong(), available).toInt()
                if (toRead <= 0) return -1
                return synchronized(raf) {
                    raf.seek(position)
                    raf.read(buffer, offset, toRead)
                }
            }

            override fun getSize(): Long {
                if (expectedSize > 0L) return expectedSize
                return if (isEof) writtenBytes else -1L
            }

            override fun close() {
                runCatching { raf.close() }
            }
        }
    }
}
