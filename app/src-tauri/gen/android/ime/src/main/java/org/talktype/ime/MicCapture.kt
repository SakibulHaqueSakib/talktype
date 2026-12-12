package org.talktype.ime

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTimestamp
import android.media.MediaRecorder
import android.os.Process
import android.util.Log
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicLong

/** 16 kHz mono AudioRecord. Setup and blocking reads stay off the IME thread. */
class MicCapture(
    deferFrames: Boolean = false,
    private val onFrame: (FloatArray, Long) -> Unit,
    private val onLost: () -> Unit,
) {
    private data class Frame(val samples: FloatArray, val capturedNs: Long)

    @Volatile private var running = false
    @Volatile private var finishNs = Long.MAX_VALUE
    private val ready = CountDownLatch(if (deferFrames) 1 else 0)
    private val commandDownNs = AtomicLong()
    private val deliveryLock = Any()

    fun start(context: Context): Boolean {
        if (running) return true
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) return false
        running = true
        Thread({ record() }, "tt-audio").start()
        return true
    }

    @Suppress("MissingPermission")
    private fun openRecorder(): AudioRecord {
        val min = AudioRecord.getMinBufferSize(Wav.RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        return AudioRecord(
            MediaRecorder.AudioSource.VOICE_RECOGNITION, Wav.RATE, AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT, maxOf(min, CHUNK_SAMPLES * 2 * 2),
        )
    }

    private fun record() {
        val pcm = ShortArray(CHUNK_SAMPLES)
        val stamp = AudioTimestamp()
        val buffered = ArrayDeque<Frame>()
        var read = 0L
        var finished = false
        var reopened = 0
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
            // One capture for the whole session. The recorder is only reopened if the audio server drops it under us
            // (a phone call, another app taking the mic and giving it back): ending the session for that is worse.
            while (running && !finished) {
                val rec = openRecorder()
                var dropped = false
                try {
                    if (!running || rec.state != AudioRecord.STATE_INITIALIZED) return
                    rec.startRecording()
                    if (rec.recordingState != AudioRecord.RECORDSTATE_RECORDING) return
                    Log.i("TTPerf", "mic buffer_frames=${rec.bufferSizeInFrames} capture_chunk_samples=$CHUNK_SAMPLES reopened=$reopened")

                    while (running) {
                        val n = rec.read(pcm, 0, pcm.size)
                        if (n < 0) {
                            dropped = true
                            break
                        }
                        if (n == 0 || !running) continue
                        read += n
                        val now = System.nanoTime()
                        val captured = if (rec.getTimestamp(stamp, AudioTimestamp.TIMEBASE_MONOTONIC) == AudioRecord.SUCCESS) {
                            (stamp.nanoTime + (read - stamp.framePosition) * NS_PER_SAMPLE).coerceAtMost(now)
                        } else now
                        logFirstCommandAudio(captured, now)
                        val frame = Frame(FloatArray(n) { pcm[it] / 32768f }, captured)
                        if (ready.count == 0L) {
                            while (running && buffered.isNotEmpty()) deliver(buffered.removeFirst())
                            deliver(frame)
                        } else if (read <= 15 * Wav.RATE) {
                            buffered.addLast(frame)
                        } else {
                            return
                        }
                        if (captured >= finishNs) {
                            finished = true
                            break
                        }
                    }
                } finally {
                    runCatching { rec.stop() }
                    rec.release()
                }
                if (dropped) {
                    if (!running || ++reopened > MAX_REOPENS) return
                    Log.w(TalkTypeIme.TAG, "AudioRecord was dropped; reopening ($reopened)")
                    // `read` is a sample count on the recorder's own clock: the new recorder starts at 0 again.
                    read = 0
                }
            }
            if (finished) {
                // Cold model load can outlast the hold. Release the recorder
                // first, then deliver just the saved frames once the engine is ready.
                ready.await()
                while (running && buffered.isNotEmpty()) deliver(buffered.removeFirst())
            }
        } catch (e: RuntimeException) {
            Log.w(TalkTypeIme.TAG, "AudioRecord capture failed", e)
        } finally {
            if (running && !finished) onLost()
            running = false
        }
    }

    fun commandDown(atNs: Long) { commandDownNs.set(atNs) }

    private fun logFirstCommandAudio(capturedNs: Long, readNs: Long) {
        val down = commandDownNs.get()
        if (down > 0 && capturedNs >= down && commandDownNs.compareAndSet(down, 0)) {
            Log.i("TTPerf", "command touch_to_first_audio_ms=${(readNs - down) / 1_000_000.0}")
        }
    }

    /** The command-only recorder can close after supplying the release edge. */
    fun finishAt(atNs: Long) { finishNs = atNs }

    fun activate() { ready.countDown() }

    private fun deliver(frame: Frame) = synchronized(deliveryLock) {
        if (running) onFrame(frame.samples, frame.capturedNs)
    }

    fun stop() = synchronized(deliveryLock) {
        running = false
        ready.countDown()
    }

    companion object {
        private const val MAX_REOPENS = 3
        const val CHUNK_SAMPLES = Wav.RATE / 50
        const val NS_PER_SAMPLE = 1_000_000_000L / Wav.RATE
    }
}
