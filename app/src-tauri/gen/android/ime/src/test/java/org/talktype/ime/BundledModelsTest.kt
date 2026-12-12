package org.talktype.ime

import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.security.MessageDigest
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class BundledModelsTest {
    @Rule @JvmField val tmp = TemporaryFolder()

    private class FakeAssets(private val files: Map<String, ByteArray>) : BundledModels.AssetSource {
        override fun list(path: String): List<String> {
            val prefix = if (path.isEmpty()) "" else "$path/"
            return files.keys
                .filter { it.startsWith(prefix) }
                .map { it.removePrefix(prefix).substringBefore('/') }
                .distinct()
        }

        override fun open(path: String): InputStream =
            ByteArrayInputStream(files[path] ?: throw IOException("missing asset: $path"))
    }

    private fun sha256(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    private fun catalogJson(vararg entries: Triple<String, String, List<Pair<String, ByteArray>>>): String {
        val arts = entries.joinToString(",") { (id, ver, files) ->
            val fs = files.joinToString(",") { (name, data) ->
                """{"name":"$name","size":${data.size},"sha256":"${sha256(data)}"}"""
            }
            """{"id":"$id","version":"$ver","files":[$fs]}"""
        }
        return """{"schema":1,"artifacts":[$arts]}"""
    }

    @Test
    fun normalBuildWithoutBundledAssetsIsNoOp() {
        val modelsDir = tmp.newFolder("models")
        val assets = FakeAssets(emptyMap())
        assertFalse(BundledModels.needsInstall(assets, modelsDir))
        var calls = 0
        BundledModels.install(assets, modelsDir) { _, _ -> calls++ }
        assertEquals(0, calls)
        assertTrue(modelsDir.listFiles().isNullOrEmpty())
    }

    @Test
    fun copiesAtomicallyChecksSha256ReportsProgressAndSkipsWhenPresent() {
        val vadBytes = "fake-silero-vad-data".toByteArray()
        val punctBytes = ByteArray(128 * 1024) { (it % 251).toByte() }
        val vocabBytes = "0\t-1.0\t<unk>\n".toByteArray()
        val json = catalogJson(
            Triple("silero-vad", "v1", listOf("silero_vad.onnx" to vadBytes)),
            Triple("punct47", "v2", listOf("model.int8.onnx" to punctBytes, "vocab.tsv" to vocabBytes)),
            Triple("unbundled-pack", "v9", listOf("other.onnx" to "x".toByteArray())),
        )
        val assets = FakeAssets(
            mapOf(
                "bundled-models/catalog.json" to json.toByteArray(),
                "bundled-models/silero-vad/v1/silero_vad.onnx" to vadBytes,
                "bundled-models/punct47/v2/model.int8.onnx" to punctBytes,
                "bundled-models/punct47/v2/vocab.tsv" to vocabBytes,
            )
        )
        val modelsDir = File(tmp.root, "files/models")
        assertTrue(BundledModels.needsInstall(assets, modelsDir))

        val progress = mutableListOf<Pair<Long, Long>>()
        BundledModels.install(assets, modelsDir) { done, total -> progress.add(done to total) }

        val expectedTotal = (vadBytes.size + punctBytes.size + vocabBytes.size).toLong()
        assertFalse(BundledModels.needsInstall(assets, modelsDir))
        assertTrue(progress.isNotEmpty())
        assertEquals(0L to expectedTotal, progress.first())
        assertEquals(expectedTotal to expectedTotal, progress.last())
        assertArrayEquals(vadBytes, File(modelsDir, "silero-vad/v1/silero_vad.onnx").readBytes())
        assertArrayEquals(punctBytes, File(modelsDir, "punct47/v2/model.int8.onnx").readBytes())
        assertArrayEquals(vocabBytes, File(modelsDir, "punct47/v2/vocab.tsv").readBytes())
        assertFalse(File(modelsDir, "unbundled-pack").exists())
        // No staging leftovers.
        assertTrue(File(modelsDir, "punct47").listFiles()!!.none { it.name.startsWith(".staging-") })

        // Second run skips completely.
        var secondCalls = 0
        BundledModels.install(assets, modelsDir) { _, _ -> secondCalls++ }
        assertEquals(0, secondCalls)
    }

    @Test
    fun rejectsChecksumMismatchAndLeavesNoPartialFiles() {
        val good = "good-bytes".toByteArray()
        val bad = "bad!-bytes".toByteArray() // same length, different sha256
        val json = catalogJson(Triple("silero-vad", "v1", listOf("silero_vad.onnx" to good)))
        val assets = FakeAssets(
            mapOf(
                "bundled-models/catalog.json" to json.toByteArray(),
                "bundled-models/silero-vad/v1/silero_vad.onnx" to bad,
            )
        )
        val modelsDir = File(tmp.root, "models-corrupt")
        try {
            BundledModels.install(assets, modelsDir)
            fail("expected SHA-256 mismatch")
        } catch (e: IOException) {
            assertTrue(e.message!!.contains("SHA-256"))
        }
        assertFalse(File(modelsDir, "silero-vad/v1").exists())
        assertTrue(File(modelsDir, "silero-vad").listFiles().orEmpty().isEmpty())
    }

    @Test
    fun parsesRealProjectCatalog() {
        // Test working directory is app/src-tauri/gen/android/ime.
        val catalogFile = File("../../../../../models/catalog.json")
        assertTrue("expected ${catalogFile.canonicalPath}", catalogFile.isFile)
        val artifacts = BundledModels.parseCatalog(catalogFile.readText())
        val byId = artifacts.associateBy { it.id }
        assertEquals(1, byId["silero-vad"]!!.files.size)
        assertEquals(2, byId["punct47"]!!.files.size)
        assertEquals(4, byId["sherpa-onnx-streaming-zipformer-en-2023-06-21"]!!.files.size)
    }
}
