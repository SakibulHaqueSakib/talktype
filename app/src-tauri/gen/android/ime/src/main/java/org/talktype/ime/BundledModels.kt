package org.talktype.ime

import android.content.Context
import android.content.res.AssetManager
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.security.MessageDigest
import java.util.concurrent.CopyOnWriteArrayList

/**
 * First-run copier for models bundled in APK assets (phonetest builds only).
 *
 * Reads `assets/bundled-models/catalog.json` (same schema as `models/catalog.json`), copies any
 * bundled artifact not yet present into `files/models/<id>/<version>/`, checks each file's size
 * and SHA-256 while streaming, and renames each staging directory into place atomically.
 * Normal builds bundle nothing under `assets/bundled-models/`, so all calls are fast no-ops.
 */
object BundledModels {
    const val ASSET_ROOT = "bundled-models"
    const val CATALOG_ASSET = "$ASSET_ROOT/catalog.json"

    data class ModelFile(val name: String, val size: Long, val sha256: String)
    data class Artifact(val id: String, val version: String, val files: List<ModelFile>)

    interface AssetSource {
        fun list(path: String): List<String>
        fun open(path: String): InputStream
    }

    class AndroidAssets(private val assets: AssetManager) : AssetSource {
        override fun list(path: String): List<String> = assets.list(path)?.toList().orEmpty()
        override fun open(path: String): InputStream = assets.open(path)
    }

    private val lock = Any()
    private val listeners = CopyOnWriteArrayList<(Long, Long) -> Unit>()

    fun needsInstall(context: Context): Boolean =
        needsInstall(AndroidAssets(context.assets), File(context.filesDir, "models"))

    fun needsInstall(assets: AssetSource, modelsDir: File): Boolean =
        bundledArtifacts(assets).any { !isArtifactInstalled(modelsDir, it) }

    fun ensureInstalled(context: Context, onProgress: (Long, Long) -> Unit = { _, _ -> }) {
        listeners.add(onProgress)
        try {
            synchronized(lock) {
                install(AndroidAssets(context.assets), File(context.filesDir, "models")) { done, total ->
                    for (listener in listeners) listener(done, total)
                }
            }
        } finally {
            listeners.remove(onProgress)
        }
    }

    fun bundledArtifacts(assets: AssetSource): List<Artifact> {
        val entries = assets.list(ASSET_ROOT).toSet()
        if ("catalog.json" !in entries) return emptyList()
        val json = assets.open(CATALOG_ASSET).bufferedReader(Charsets.UTF_8).use { it.readText() }
        return parseCatalog(json).filter { it.id in entries }
    }

    fun isArtifactInstalled(modelsDir: File, artifact: Artifact): Boolean {
        val dir = File(File(modelsDir, artifact.id), artifact.version)
        return dir.isDirectory && artifact.files.all { f ->
            val target = File(dir, f.name)
            target.isFile && target.length() == f.size
        }
    }

    fun install(assets: AssetSource, modelsDir: File, onProgress: (Long, Long) -> Unit = { _, _ -> }) {
        val artifacts = bundledArtifacts(assets)
        if (artifacts.isEmpty()) return
        val missing = artifacts.filterNot { isArtifactInstalled(modelsDir, it) }
        if (missing.isEmpty()) return

        val totalBytes = missing.sumOf { a -> a.files.sumOf { it.size } }
        var copiedBytes = 0L
        var lastReported = -1L
        fun report(force: Boolean = false) {
            if (force || copiedBytes - lastReported >= 512L * 1024L || copiedBytes == totalBytes) {
                lastReported = copiedBytes
                onProgress(copiedBytes, totalBytes)
            }
        }
        report(force = true)

        val buf = ByteArray(64 * 1024)
        for (artifact in missing) {
            val parentDir = File(modelsDir, artifact.id)
            val destDir = File(parentDir, artifact.version)
            parentDir.listFiles()?.filter { it.name.startsWith(".staging-") }?.forEach { it.deleteRecursively() }
            val stagingDir = File(parentDir, ".staging-${artifact.version}-${System.nanoTime()}")
            if (!stagingDir.mkdirs()) throw IOException("Could not create ${stagingDir.path}")
            try {
                for (file in artifact.files) {
                    val assetPath = "$ASSET_ROOT/${artifact.id}/${artifact.version}/${file.name}"
                    val outFile = File(stagingDir, file.name)
                    val digest = MessageDigest.getInstance("SHA-256")
                    var fileBytes = 0L
                    assets.open(assetPath).use { input ->
                        FileOutputStream(outFile).use { out ->
                            while (true) {
                                val n = input.read(buf)
                                if (n < 0) break
                                digest.update(buf, 0, n)
                                out.write(buf, 0, n)
                                fileBytes += n
                                copiedBytes += n
                                report()
                            }
                            out.flush()
                            out.fd.sync()
                        }
                    }
                    if (fileBytes != file.size) {
                        throw IOException("Size mismatch for ${artifact.id}/${file.name}: expected ${file.size}, got $fileBytes")
                    }
                    val actualSha = digest.digest().joinToString("") { "%02x".format(it) }
                    if (!actualSha.equals(file.sha256, ignoreCase = true)) {
                        throw IOException("SHA-256 mismatch for ${artifact.id}/${file.name}")
                    }
                }
                if (destDir.exists() && !destDir.deleteRecursively()) {
                    throw IOException("Could not replace incomplete ${destDir.path}")
                }
                if (!stagingDir.renameTo(destDir)) {
                    throw IOException("Could not move ${stagingDir.path} to ${destDir.path}")
                }
            } catch (t: Throwable) {
                stagingDir.deleteRecursively()
                throw t
            }
        }
        report(force = true)
    }

    internal fun parseCatalog(json: String): List<Artifact> {
        val root = MiniJson(json).parseObject()
        val artifacts = root["artifacts"] as? List<*> ?: throw IOException("catalog missing artifacts")
        return artifacts.map { item ->
            val obj = asObject(item, "artifact")
            val id = safeName(asString(obj["id"], "id"))
            val version = safeName(asString(obj["version"], "version"))
            val rawFiles = obj["files"] as? List<*> ?: throw IOException("artifact $id missing files")
            if (rawFiles.isEmpty()) throw IOException("artifact $id has no files")
            val files = rawFiles.map { f ->
                val fObj = asObject(f, "file")
                val name = safeName(asString(fObj["name"], "name"))
                val size = (fObj["size"] as? Number)?.toLong() ?: throw IOException("file $name missing size")
                val sha256 = asString(fObj["sha256"], "sha256")
                if (size <= 0 || sha256.length != 64) throw IOException("invalid metadata for $id/$name")
                ModelFile(name, size, sha256)
            }
            Artifact(id, version, files)
        }
    }

    private fun safeName(value: String): String {
        if (value.isEmpty() || !value[0].isLetterOrDigit() || value.any { !(it.isLetterOrDigit() || it in "._-") }) {
            throw IOException("invalid catalogue name: $value")
        }
        return value
    }

    private fun asObject(value: Any?, label: String): Map<String, Any?> {
        @Suppress("UNCHECKED_CAST")
        return value as? Map<String, Any?> ?: throw IOException("expected object for $label")
    }

    private fun asString(value: Any?, label: String): String =
        value as? String ?: throw IOException("expected string for $label")
}

/** Tiny strict JSON parser so catalog parsing works identically on Android and plain JVM unit tests. */
private class MiniJson(private val s: String) {
    private var i = 0

    fun parseObject(): Map<String, Any?> {
        ws()
        val obj = readObject()
        ws()
        if (i != s.length) throw IOException("trailing JSON at $i")
        return obj
    }

    private fun ws() {
        while (i < s.length && s[i] in " \t\r\n") i++
    }

    private fun readValue(): Any? {
        ws()
        if (i >= s.length) throw IOException("unexpected end of JSON")
        return when (s[i]) {
            '{' -> readObject()
            '[' -> readArray()
            '"' -> readString()
            't' -> { expect("true"); true }
            'f' -> { expect("false"); false }
            'n' -> { expect("null"); null }
            '-', in '0'..'9' -> readNumber()
            else -> throw IOException("unexpected '${s[i]}' at $i")
        }
    }

    private fun readObject(): Map<String, Any?> {
        expect("{")
        val out = LinkedHashMap<String, Any?>()
        ws()
        if (peek('}')) { i++; return out }
        while (true) {
            ws()
            val key = readString()
            ws()
            expect(":")
            out[key] = readValue()
            ws()
            when {
                peek(',') -> i++
                peek('}') -> { i++; return out }
                else -> throw IOException("expected ',' or '}' at $i")
            }
        }
    }

    private fun readArray(): List<Any?> {
        expect("[")
        val out = ArrayList<Any?>()
        ws()
        if (peek(']')) { i++; return out }
        while (true) {
            out.add(readValue())
            ws()
            when {
                peek(',') -> i++
                peek(']') -> { i++; return out }
                else -> throw IOException("expected ',' or ']' at $i")
            }
        }
    }

    private fun readString(): String {
        expect("\"")
        val sb = StringBuilder()
        while (i < s.length) {
            val c = s[i++]
            if (c == '"') return sb.toString()
            if (c != '\\') { sb.append(c); continue }
            if (i >= s.length) throw IOException("unterminated escape")
            when (val e = s[i++]) {
                '"', '\\', '/' -> sb.append(e)
                'b' -> sb.append('\b')
                'f' -> sb.append('\u000C')
                'n' -> sb.append('\n')
                'r' -> sb.append('\r')
                't' -> sb.append('\t')
                'u' -> {
                    if (i + 4 > s.length) throw IOException("short \\u escape")
                    sb.append(s.substring(i, i + 4).toInt(16).toChar())
                    i += 4
                }
                else -> throw IOException("bad escape \\$e")
            }
        }
        throw IOException("unterminated string")
    }

    private fun readNumber(): Number {
        val start = i
        if (peek('-')) i++
        while (i < s.length && s[i].isDigit()) i++
        var isFloat = false
        if (peek('.')) { isFloat = true; i++; while (i < s.length && s[i].isDigit()) i++ }
        if (i < s.length && (s[i] == 'e' || s[i] == 'E')) {
            isFloat = true; i++
            if (i < s.length && (s[i] == '+' || s[i] == '-')) i++
            while (i < s.length && s[i].isDigit()) i++
        }
        val text = s.substring(start, i)
        return if (isFloat) text.toDouble() else text.toLong()
    }

    private fun peek(c: Char) = i < s.length && s[i] == c

    private fun expect(token: String) {
        if (!s.startsWith(token, i)) throw IOException("expected '$token' at $i")
        i += token.length
    }
}
