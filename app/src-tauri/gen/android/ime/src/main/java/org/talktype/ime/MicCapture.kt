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

/** 16 kHz mono AudioRecord. Capture and its blocking reads stay off the IME thread. */
class MicCapture(
    deferFrames: Boolean = false,
    private val onFrame: (FloatArray, Long) -> Unit,
    private val onLost: () -> Unit,
) {
    private data class Frame(val samples: FloatArray, val capturedNs: Long)

    @Volatile private var running = false
    @Volatile private var ready = !deferFrames
    private val deliveryLock = Any()

    @Suppress("MissingPermission")
    fun start(context: Context): Boolean {
        if (running) return true
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) return false
        val min = AudioRecord.getMinBufferSize(Wav.RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val rec = AudioRecord(
            MediaRecorder.AudioSource.VOICE_RECOGNITION, Wav.RATE, AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT, maxOf(min, CHUNK_SAMPLES * 2 * 2),
        )
        if (rec.state != AudioRecord.STATE_INITIALIZED) {
            rec.release()
            return false
        }
        try {
            rec.startRecording()
        } catch (_: RuntimeException) {
            rec.release()
            return false
        }
        if (rec.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
            rec.release()
            return false
        }
        Log.i("TTPerf", "mic buffer_frames=${rec.bufferSizeInFrames} capture_chunk_samples=$CHUNK_SAMPLES")
        running = true
        Thread({ record(rec) }, "tt-audio").start()
        return true
    }

    private fun record(rec: AudioRecord) {
        val pcm = ShortArray(CHUNK_SAMPLES)
        val stamp = AudioTimestamp()
        val buffered = ArrayDeque<Frame>()
        var read = 0L
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
            while (running) {
                val n = rec.read(pcm, 0, pcm.size)
                if (n < 0) break
                if (n == 0 || !running) continue
                read += n
                val now = System.nanoTime()
                val captured = if (rec.getTimestamp(stamp, AudioTimestamp.TIMEBASE_MONOTONIC) == AudioRecord.SUCCESS) {
                    (stamp.nanoTime + (read - stamp.framePosition) * NS_PER_SAMPLE).coerceAtMost(now)
                } else now
                val frame = Frame(FloatArray(n) { pcm[it] / 32768f }, captured)
                if (ready) {
                    while (running && buffered.isNotEmpty()) deliver(buffered.removeFirst())
                    deliver(frame)
                } else if (read <= 15 * Wav.RATE) {
                    buffered.addLast(frame)
                } else {
                    break
                }
            }
        } catch (e: RuntimeException) {
            Log.w(TalkTypeIme.TAG, "AudioRecord capture failed", e)
        } finally {
            runCatching { rec.stop() }
            rec.release()
            if (running) onLost()
            running = false
        }
    }

    fun activate() { ready = true }

    private fun deliver(frame: Frame) = synchronized(deliveryLock) {
        if (running) onFrame(frame.samples, frame.capturedNs)
    }

    fun stop() = synchronized(deliveryLock) { running = false }

    companion object {
        const val CHUNK_SAMPLES = Wav.RATE / 50
        const val NS_PER_SAMPLE = 1_000_000_000L / Wav.RATE
    }
}
