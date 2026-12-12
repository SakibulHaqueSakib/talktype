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
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicLong

/** 16 kHz mono AudioRecord. Setup and blocking reads stay off the IME thread. */
class MicCapture(
    deferFrames: Boolean = false,
    onFrame: (ByteArray, Long) -> Unit,
    private val onFinished: () -> Unit,
    private val onLost: () -> Unit,
) {

    @Volatile private var running = false
    @Volatile private var finishNs = Long.MAX_VALUE
    private val buffer = CaptureBuffer(deferFrames, onFrame)
    private val commandDownNs = AtomicLong()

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
            // Allow scheduling stalls while still reading in 20 ms chunks.
            AudioFormat.ENCODING_PCM_16BIT, maxOf(min, Wav.RATE * 2 / 3),
        )
    }

    private fun record() {
        val pcm = ByteBuffer.allocateDirect(CHUNK_SAMPLES * 2).order(ByteOrder.LITTLE_ENDIAN)
        val stamp = AudioTimestamp()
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
                        pcm.clear()
                        val n = rec.read(pcm, pcm.capacity())
                        if (n < 0) {
                            dropped = true
                            break
                        }
                        if (!running) break
                        if (n == 0) {
                            if (System.nanoTime() >= finishNs) return
                            continue
                        }
                        read += n / 2
                        val now = System.nanoTime()
                        val captured = if (rec.getTimestamp(stamp, AudioTimestamp.TIMEBASE_MONOTONIC) == AudioRecord.SUCCESS) {
                            // A stale device timestamp must not keep a stopped mic open.
                            val end = stamp.nanoTime + (read - stamp.framePosition) * NS_PER_SAMPLE
                            if (end in (now - 500_000_000L)..now) end else now
                        } else now
                        logFirstCommandAudio(captured, now)
                        val bytes = ByteArray(n)
                        pcm.get(bytes)
                        if (!buffer.offer(bytes, captured)) {
                            if (running) Log.w(TalkTypeIme.TAG, "Model startup audio buffer full")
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
                buffer.finish()
                if (running) onFinished()
                running = false
            }
        } catch (e: RuntimeException) {
            Log.w(TalkTypeIme.TAG, "AudioRecord capture failed", e)
        } finally {
            if (running) onLost()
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

    /** Supply the last frame through the tap or command release before closing. */
    fun finishAt(atNs: Long) { finishNs = atNs }

    fun activate() = buffer.activate()

    fun stop() {
        running = false
        buffer.cancel()
    }

    companion object {
        private const val MAX_REOPENS = 3
        const val CHUNK_SAMPLES = Wav.RATE / 50
        const val NS_PER_SAMPLE = 1_000_000_000L / Wav.RATE
    }
}
