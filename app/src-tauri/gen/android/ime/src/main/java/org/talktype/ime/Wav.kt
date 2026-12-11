package org.talktype.ime

import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder

object Wav {
    const val RATE = 16000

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
