package org.talktype.ime

import java.io.File
import org.json.JSONObject

/** A translation target the phone offers: English in, this out (one Bergamot pack, `mt-en-<code>`). */
class Target(val code: String, val chip: String, val name: String) {
    override fun toString() = name
}

val TARGETS = listOf(
    Target("es", "ES", "Spanish"),
    Target("bn", "BN", "Bengali"),
    Target("zh-Hans", "ZH", "Mandarin (Simplified)"),
    Target("zh-Hant", "ZH-T", "Mandarin (Traditional)"),
)

fun targetByCode(code: String?) = TARGETS.firstOrNull { it.code == code }

/**
 * What the keyboard shows and the engine is told: translation on or off, the target, and which packs are on
 * the phone (`installed` is null until the engine has answered).
 */
data class TranslationState(
    val on: Boolean = false,
    val target: Target = TARGETS[1],
    val installed: Set<String>? = null,
) {
    /** On, but the pack for the target is not downloaded: nothing may be typed from it. */
    val missing get() = on && installed != null && target.code !in installed

    val missingMessage get() = "Download the English → ${target.name} pack in TalkType"
}

/**
 * The companion app's choice of mode and target, in its `settings.json` (app data dir, the same one for the
 * keyboard: same package). The keyboard reads it whenever it opens and writes it back when the user toggles
 * or picks a target, so both agree. The companion's Mandarin target is one "zh"; its script setting picks the pack.
 */
object TranslationSettings {
    private fun file(dataDir: String) = File(dataDir, "settings.json")

    fun read(dataDir: String): TranslationState {
        val json = runCatching { JSONObject(file(dataDir).readText()) }.getOrNull() ?: return TranslationState()
        val code = when (val lang = json.optString("targetLang")) {
            "zh" -> if (json.optString("mandarinScript") == "simplified") "zh-Hans" else "zh-Hant"
            else -> lang
        }
        val target = targetByCode(code)
        return TranslationState(on = json.optString("mode") == "translation" && target != null, target = target ?: TARGETS[1])
    }

    /** Edit just the two fields (and the spoken language: the keyboard speaks English), leaving the rest as the app wrote it. */
    fun write(dataDir: String, state: TranslationState) {
        val f = file(dataDir)
        val json = runCatching { JSONObject(f.readText()) }.getOrNull() ?: JSONObject()
        json.put("mode", if (state.on) "translation" else "dictation")
        if (state.on) json.put("sourceLang", "en")
        json.put("targetLang", if (state.target.code.startsWith("zh")) "zh" else state.target.code)
        if (state.target.code.startsWith("zh")) {
            json.put("mandarinScript", if (state.target.code == "zh-Hans") "simplified" else "traditional")
        }
        val tmp = File(f.path + ".tmp")
        tmp.writeText(json.toString(2))
        tmp.renameTo(f)
    }
}
