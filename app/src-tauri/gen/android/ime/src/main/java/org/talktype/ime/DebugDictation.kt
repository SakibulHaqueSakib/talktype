package org.talktype.ime

import android.os.Handler
import android.os.Looper
import android.util.Log
import com.k2fsa.sherpa.onnx.OnlineRecognizer
import com.k2fsa.sherpa.onnx.OnlineStream
import java.io.File
import java.util.concurrent.Executors

/**
 * ponytail: DEBUG PATH. Until the Rust engine is wired in through UniFFI (a later task), the mic pad feeds
 * audio straight into a sherpa-onnx recognizer and turns each hypothesis into TextOps with no commit policy:
 * hypothesis -> Tentative, endpoint -> Commit-all. No punctuation model, wake word, VAD or commands;
 * casing is a crude lowercase + capital first letter. Replace this whole class with the engine's op stream.
 */
class DebugDictation(
    private val models: File,
    private val editorId: () -> Long,
    private val onOp: (TextOp) -> Unit,
    private val onLevel: (Float) -> Unit,
    private val onState: (String) -> Unit,
) {
    private val asr = Executors.newSingleThreadExecutor { Thread(it, "tt-asr") }
    private val main = Handler(Looper.getMainLooper())
    private var recognizer: OnlineRecognizer? = null
    private var stream: OnlineStream? = null
    private var seq = 0L
    private var lastShown = ""
    private var committedAny = false

    @Volatile var active = false
        private set

    /** Called on the main thread. Loads the model on first use (cold load: seconds). */
    fun begin() {
        if (active) return
        active = true
        lastShown = ""
        onState("loading")
        asr.execute {
            try {
                if (recognizer == null) recognizer = Sherpa.english(models)
                stream = recognizer!!.createStream()
                main.post { onState("listening") }
            } catch (t: Throwable) {
                Log.e(TAG, "load failed", t)
                active = false
                main.post { onState("error:${t.message}") }
            }
        }
    }

    /** Audio thread or injector thread. */
    fun feed(samples: FloatArray) {
        if (!active) return
        onLevel(MicCapture.rms(samples))
        asr.execute {
            val r = recognizer ?: return@execute
            val s = stream ?: return@execute
            s.acceptWaveform(samples, Sherpa.RATE)
            while (r.isReady(s)) r.decode(s)
            val text = r.getResult(s).text.trim()
            if (r.isEndpoint(s)) {
                r.reset(s)
                emitCommit(text)
            } else if (text != lastShown) {
                lastShown = text
                send { TextOp.Tentative(++seq, editorId(), (if (committedAny) " " else "") + pretty(text)) }
            }
        }
    }

    /** Stop: flush what is left as final text. */
    fun end() {
        if (!active) return
        active = false
        asr.execute {
            val r = recognizer ?: return@execute
            val s = stream ?: return@execute
            s.acceptWaveform(FloatArray(Sherpa.RATE / 2), Sherpa.RATE) // flush the tail
            s.inputFinished()
            while (r.isReady(s)) r.decode(s)
            val text = r.getResult(s).text.trim()
            s.release()
            stream = null
            emitCommit(text)
            main.post { onState("idle") }
        }
    }

    fun release() = asr.execute { stream?.release(); recognizer?.release(); recognizer = null; stream = null }

    private fun emitCommit(raw: String) {
        lastShown = ""
        if (raw.isEmpty()) { send { TextOp.Clear(++seq, editorId()) }; return }
        val sep = if (committedAny) " " else ""
        committedAny = true
        send { TextOp.Commit(++seq, editorId(), sep + pretty(raw), "") }
    }

    private fun send(make: () -> TextOp) = main.post { onOp(make()) }

    private fun pretty(t: String): String {
        val lower = t.lowercase()
        return lower.replaceFirstChar { it.uppercase() }
    }

    private companion object { const val TAG = "TTDebugDictation" }
}
