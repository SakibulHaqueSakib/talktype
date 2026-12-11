package org.talktype.ime

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import kotlin.math.sqrt

/** 16 kHz mono `AudioRecord` on its own thread. `onFrame` runs on that thread with ~100 ms of samples. */
class MicCapture(private val onFrame: (FloatArray) -> Unit) {
    @Volatile private var running = false
    private var thread: Thread? = null

    @Suppress("MissingPermission")
    fun start(context: Context): Boolean {
        if (running) return true
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) return false
        val chunk = Sherpa.RATE / 10
        val min = AudioRecord.getMinBufferSize(Sherpa.RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val rec = AudioRecord(
            MediaRecorder.AudioSource.VOICE_RECOGNITION, Sherpa.RATE, AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT, maxOf(min, chunk * 2 * 4),
        )
        if (rec.state != AudioRecord.STATE_INITIALIZED) { rec.release(); return false }
        running = true
        thread = Thread({
            val pcm = ShortArray(chunk)
            rec.startRecording()
            try {
                while (running) {
                    val n = rec.read(pcm, 0, chunk)
                    if (n <= 0) continue
                    onFrame(FloatArray(n) { pcm[it] / 32768f })
                }
            } finally {
                rec.stop(); rec.release()
            }
        }, "tt-audio").also { it.priority = Thread.MAX_PRIORITY; it.start() }
        return true
    }

    fun stop() {
        running = false
        thread?.join(500)
        thread = null
    }

    companion object {
        fun rms(x: FloatArray): Float {
            if (x.isEmpty()) return 0f
            var s = 0.0
            for (v in x) s += v * v
            return sqrt(s / x.size).toFloat()
        }
    }
}
