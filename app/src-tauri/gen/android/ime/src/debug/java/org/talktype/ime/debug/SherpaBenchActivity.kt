package org.talktype.ime.debug

import android.app.Activity
import android.os.Bundle
import android.os.Debug
import android.os.SystemClock
import android.util.Log
import org.json.JSONObject
import org.talktype.ime.Sherpa
import java.io.File

/**
 * Standalone sherpa-onnx check: `am start -n .../SherpaBenchActivity --es wav <path>[,<path>...] --ei threads 2`.
 * Streams each clip through the English zipformer in 100 ms chunks as fast as it will go and reports the
 * real-time factor (decode time / audio time) and memory. Result: logcat tag TTBench and files/bench.json.
 */
class SherpaBenchActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val wavs = intent.getStringExtra("wav").orEmpty().split(",").filter { it.isNotBlank() }
        val threads = intent.getIntExtra("threads", 2)
        Thread({
            val out = JSONObject()
            try {
                val models = File(filesDir, "models")
                val pss0 = pssMb()
                val tLoad = SystemClock.elapsedRealtime()
                val rec = Sherpa.english(models, threads)
                out.put("load_ms", SystemClock.elapsedRealtime() - tLoad)
                out.put("pss_mb_before_load", pss0)
                out.put("pss_mb_after_load", pssMb())
                out.put("threads", threads)
                out.put("abi", android.os.Build.SUPPORTED_ABIS[0])
                var audio = 0.0; var decode = 0.0
                val clips = org.json.JSONArray()
                for (w in wavs) {
                    val x = Sherpa.normalised(Sherpa.readWav(File(w)))
                    val s = rec.createStream()
                    val t = SystemClock.elapsedRealtimeNanos()
                    var i = 0
                    var text = ""
                    var firstTokenMs = -1.0
                    while (i < x.size) {
                        s.acceptWaveform(x.copyOfRange(i, minOf(x.size, i + 1600)), Sherpa.RATE)
                        i += 1600
                        while (rec.isReady(s)) rec.decode(s)
                        if (firstTokenMs < 0 && rec.getResult(s).text.isNotBlank()) firstTokenMs = (SystemClock.elapsedRealtimeNanos() - t) / 1e6
                    }
                    s.acceptWaveform(FloatArray(Sherpa.RATE), Sherpa.RATE) // trailing silence, like the IME
                    s.inputFinished()
                    while (rec.isReady(s)) rec.decode(s)
                    text = rec.getResult(s).text
                    val dt = (SystemClock.elapsedRealtimeNanos() - t) / 1e9
                    s.release()
                    val secs = x.size.toDouble() / Sherpa.RATE
                    audio += secs; decode += dt
                    clips.put(JSONObject().put("wav", File(w).name).put("audio_s", secs).put("decode_s", dt).put("rtf", dt / secs).put("text", text))
                }
                out.put("clips", clips)
                out.put("audio_s", audio); out.put("decode_s", decode)
                out.put("rtf", if (audio > 0) decode / audio else 0.0)
                out.put("pss_mb_after_decode", pssMb())
                out.put("vm_hwm_mb", statusMb("VmHWM"))
                out.put("vm_rss_mb", statusMb("VmRSS"))
                rec.release()
            } catch (t: Throwable) {
                out.put("error", t.toString())
            }
            File(filesDir, "bench.json").writeText(out.toString(2))
            Log.i("TTBench", out.toString())
            runOnUiThread { finish() }
        }, "bench").start()
    }

    private fun pssMb(): Int = Debug.MemoryInfo().also { Debug.getMemoryInfo(it) }.totalPss / 1024

    private fun statusMb(key: String): Int =
        File("/proc/self/status").readLines().firstOrNull { it.startsWith("$key:") }?.filter { it.isDigit() }?.toInt()?.div(1024) ?: -1
}
