package dev.mobra.connekt.internal

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ChannelResult
import kotlinx.coroutines.channels.ClosedSendChannelException
import kotlinx.coroutines.channels.ReceiveChannel

/**
 * Thread-safe bounded FIFO outbound queue supporting both suspending single-item [send]
 * and atomic all-or-nothing multi-item [trySendBatch].
 *
 * Used for the bulk lane so multi-chunk non-blocking [dev.mobra.connekt.OutboundStream.tryWrite]
 * calls either enqueue all chunks contiguously or enqueue none when capacity is insufficient.
 */
internal class BoundedBatchChannel<T>(
    val capacity: Int,
) {
    init {
        require(capacity > 0) { "capacity must be positive, was $capacity" }
    }

    private val lock = Any()
    private val inner = Channel<T>(capacity = Channel.UNLIMITED)
    private var inFlight: Int = 0
    private var closed: Boolean = false
    private val waiters = ArrayDeque<CompletableDeferred<Unit>>()

    /**
     * Receive handle for use in `select { receiveChannel.onReceiveCatching { ... } }`.
     * Callers that dequeue directly from [receiveChannel] MUST invoke [onItemConsumed]
     * for every successfully received item.
     */
    val receiveChannel: ReceiveChannel<T>
        get() = inner

    val bufferedCount: Int
        get() = synchronized(lock) { inFlight }

    fun trySend(item: T): Boolean = trySendBatch(listOf(item))

    /**
     * Atomically reserves space for all [items] and enqueues them in order, or returns `false`
     * without enqueuing anything if closed or insufficient capacity remains.
     */
    fun trySendBatch(items: List<T>): Boolean {
        if (items.isEmpty()) {
            return synchronized(lock) { !closed }
        }
        synchronized(lock) {
            if (closed) return false
            if (items.size > capacity || inFlight + items.size > capacity) {
                return false
            }
            inFlight += items.size
            for (item in items) {
                inner.trySend(item)
            }
            return true
        }
    }

    suspend fun send(item: T) {
        while (true) {
            val waiter: CompletableDeferred<Unit>? = synchronized(lock) {
                if (closed) {
                    throw ClosedSendChannelException("Channel was closed")
                }
                if (inFlight < capacity) {
                    inFlight += 1
                    inner.trySend(item)
                    null
                } else {
                    CompletableDeferred<Unit>().also { waiters.addLast(it) }
                }
            }
            if (waiter == null) return
            try {
                waiter.await()
            } catch (t: Throwable) {
                val shouldForwardWakeup = synchronized(lock) {
                    val removed = waiters.remove(waiter)
                    waiter.cancel()
                    !removed && !closed
                }
                if (shouldForwardWakeup) {
                    wakeOneWaiter()
                }
                throw t
            }
        }
    }

    fun tryReceive(): ChannelResult<T> {
        val res = inner.tryReceive()
        if (res.isSuccess) {
            onItemConsumed()
        }
        return res
    }

    fun onItemConsumed() {
        val next = synchronized(lock) {
            inFlight = (inFlight - 1).coerceAtLeast(0)
            pollActiveWaiterLocked()
        }
        next?.complete(Unit)
    }

    fun close() {
        val pending = synchronized(lock) {
            if (closed) return
            closed = true
            inner.close()
            ArrayList(waiters).also { waiters.clear() }
        }
        val err = ClosedSendChannelException("Channel was closed")
        for (waiter in pending) {
            waiter.completeExceptionally(err)
        }
    }

    private fun wakeOneWaiter() {
        val next = synchronized(lock) { pollActiveWaiterLocked() }
        next?.complete(Unit)
    }

    private fun pollActiveWaiterLocked(): CompletableDeferred<Unit>? {
        while (waiters.isNotEmpty()) {
            val w = waiters.removeFirst()
            if (w.isActive) return w
        }
        return null
    }
}
