package org.talktype.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit

class CaptureBufferTest {
    private val frames = mutableListOf<Pair<Byte, Long>>()
    private val buffer = CaptureBuffer(true, { bytes, ns -> frames.add(bytes.first() to ns) }, maxBytes = 4)

    @Test fun coldStartDeliversOnceInCaptureOrder() {
        buffer.offer(byteArrayOf(1, 0), 10)
        buffer.offer(byteArrayOf(2, 0), 20)
        assertTrue(frames.isEmpty())
        buffer.activate()
        buffer.offer(byteArrayOf(3, 0), 30)
        buffer.finish()
        assertEquals(listOf(1.toByte() to 10L, 2.toByte() to 20L, 3.toByte() to 30L), frames)
    }

    @Test fun stopBeforeReadyFlushesEvenWithoutAnotherRead() {
        buffer.offer(byteArrayOf(7, 0), 22)
        val finish = FutureTask { buffer.finish() }
        Thread(finish).start()
        buffer.activate()
        finish.get(2, TimeUnit.SECONDS)
        assertEquals(listOf(7.toByte() to 22L), frames)
    }

    @Test fun cancellationReleasesWaiterAndDiscardsFrames() {
        buffer.offer(byteArrayOf(1, 0), 10)
        val finish = FutureTask { buffer.finish() }
        Thread(finish).start()
        buffer.cancel()
        finish.get(2, TimeUnit.SECONDS)
        buffer.activate()
        assertFalse(buffer.offer(byteArrayOf(2, 0), 20))
        assertTrue(frames.isEmpty())
    }

    @Test fun startupLimitCountsBufferedBytesAcrossRecorderReopens() {
        assertTrue(buffer.offer(ByteArray(4), 10))
        assertFalse(buffer.offer(ByteArray(2), 20))
    }
}
