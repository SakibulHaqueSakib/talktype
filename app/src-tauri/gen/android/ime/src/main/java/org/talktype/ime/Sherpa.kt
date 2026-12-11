package org.talktype.ime

import com.k2fsa.sherpa.onnx.EndpointConfig
import com.k2fsa.sherpa.onnx.EndpointRule
import com.k2fsa.sherpa.onnx.FeatureConfig
import com.k2fsa.sherpa.onnx.OnlineModelConfig
import com.k2fsa.sherpa.onnx.OnlineRecognizer
import com.k2fsa.sherpa.onnx.OnlineRecognizerConfig
import com.k2fsa.sherpa.onnx.OnlineTransducerModelConfig
import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** The English streaming zipformer, configured like core/talktype-desktop/src/asr.rs (greedy, 2 threads, 0.6 s pause). */
object Sherpa {
    const val MODEL_DIR = "sherpa-onnx-streaming-zipformer-en-2023-06-21"
    const val RATE = 16000

    fun english(models: File, threads: Int = 2): OnlineRecognizer {
        val d = File(models, MODEL_DIR)
        fun f(n: String) = File(d, n).also { require(it.exists()) { "missing model file ${it.path}" } }.path
        val model = OnlineModelConfig(
            transducer = OnlineTransducerModelConfig(
                encoder = f("encoder-epoch-99-avg-1.int8.onnx"),
                decoder = f("decoder-epoch-99-avg-1.onnx"),
                joiner = f("joiner-epoch-99-avg-1.int8.onnx"),
            ),
            tokens = f("tokens.txt"),
            numThreads = threads,
            provider = "cpu",
        )
        val config = OnlineRecognizerConfig(
            featConfig = FeatureConfig(sampleRate = RATE, featureDim = 80),
            modelConfig = model,
            endpointConfig = EndpointConfig(
                rule1 = EndpointRule(false, 2.4f, 0.0f),
                rule2 = EndpointRule(true, 0.6f, 0.0f),
                rule3 = EndpointRule(false, 0.0f, 20.0f),
            ),
            enableEndpoint = true,
            decodingMethod = "greedy_search",
        )
        return OnlineRecognizer(assetManager = null, config = config)
    }

    /**
     * ponytail: the FLEURS clips peak at 0.003-0.014, far below mic level; core/talktype-core/src/agc.rs fixes that
     * on desktop. Until the engine (and its AGC) is wired in, injected clips are peak-normalised to 0.5 instead.
     */
    fun normalised(x: FloatArray): FloatArray {
        val peak = x.maxOfOrNull { kotlin.math.abs(it) } ?: 0f
        if (peak < 1e-5f) return x
        val g = 0.5f / peak
        return FloatArray(x.size) { x[it] * g }
    }

    /** Mono 16 kHz WAV, 16-bit PCM or 32-bit float (the FLEURS cache is float). */
    fun readWav(path: File): FloatArray {
        RandomAccessFile(path, "r").use { raf ->
            val b = ByteBuffer.allocate(raf.length().toInt()).order(ByteOrder.LITTLE_ENDIAN)
            raf.channel.read(b); b.flip()
            b.position(12)
            var format = 1; var bits = 16; var rate = RATE
            while (b.remaining() >= 8) {
                val id = ByteArray(4).also { b.get(it) }.toString(Charsets.US_ASCII)
                val size = b.int
                if (id == "fmt ") {
                    format = b.short.toInt(); b.short; rate = b.int; b.int; b.short; bits = b.short.toInt()
                    b.position(b.position() + size - 16)
                } else if (id == "data") {
                    require(rate == RATE) { "need 16 kHz, got $rate" }
                    val n = minOf(size, b.remaining())
                    val out = FloatArray(n / (bits / 8))
                    if (format == 3) for (i in out.indices) out[i] = b.float
                    else for (i in out.indices) out[i] = b.short / 32768f
                    return out
                } else b.position(b.position() + size)
            }
        }
        error("no data chunk in $path")
    }
}
