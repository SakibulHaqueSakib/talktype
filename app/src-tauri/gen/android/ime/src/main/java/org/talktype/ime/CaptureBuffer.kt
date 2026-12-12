package org.talktype.ime

import java.util.concurrent.CountDownLatch

/**
 * One producer (the recorder). Keep PCM until engine.start succeeds, even if
 * the user has already stopped. Cancellation on a focus change is immediate.
 */
internal class CaptureBuffer(
    deferred: Boolean,
    private val deliver: (ByteArray, Long) -> Unit,
    private val maxBytes: Int = 30 * Wav.RATE * 2,
) {
    private data class Frame(val pcm: ByteArray, val endNs: Long)

    private val ready = CountDownLatch(if (deferred) 1 else 0)
    private val pending = ArrayDeque<Frame>()
    private var bufferedBytes = 0
    @Volatile private var cancelled = false

    fun activate() = ready.countDown()

    // Synchronize only one non-blocking push at a time. Never wait for model
    // loading or an entire backlog from the IME's main thread.
    @Synchronized fun cancel() {
        cancelled = true
        activate()
    }

    @Synchronized private fun push(pcm: ByteArray, endNs: Long) {
        if (!cancelled) deliver(pcm, endNs)
    }

    fun offer(pcm: ByteArray, endNs: Long): Boolean {
        if (cancelled) return false
        if (ready.count == 0L) {
            drain()
            push(pcm, endNs)
        } else {
            if (bufferedBytes + pcm.size > maxBytes) return false
            pending.addLast(Frame(pcm, endNs))
            bufferedBytes += pcm.size
        }
        return true
    }

    /** Called after releasing the device, so a cold load never extends recording. */
    fun finish() {
        ready.await()
        drain()
    }

    private fun drain() {
        while (!cancelled && pending.isNotEmpty()) {
            val frame = pending.removeFirst()
            push(frame.pcm, frame.endNs)
        }
        bufferedBytes = 0
    }
}
