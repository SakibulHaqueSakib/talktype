package org.talktype.ime

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.inputmethodservice.InputMethodService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import java.io.File

/**
 * The TalkType keyboard service. Owns the keyboard view, the [TextOpsApplier] for the focused editor and the
 * mic/dictation session. Voice runs on the DEBUG path ([DebugDictation]) until the engine is wired in.
 */
class TalkTypeIme : InputMethodService(), KeyboardView.Listener {
    private lateinit var kb: KeyboardView
    private val applier = TextOpsApplier()
    private val main = Handler(Looper.getMainLooper())

    private var editorId = 0L
    private var lastField = ""
    private var secure = false
    private var themeOverride: String? = null
    private var committedPreview = ""
    private var dictation: DebugDictation? = null
    private var mic: MicCapture? = null
    private var injecting = false
    private var t0 = 0L

    // ------------------------------------------------------------------ lifecycle

    override fun onCreate() {
        super.onCreate()
        if (debuggable()) registerDebugReceiver()
    }

    override fun onDestroy() {
        runCatching { unregisterReceiver(debugReceiver) }
        stopDictation()
        dictation?.release()
        super.onDestroy()
    }

    override fun onCreateInputView(): View {
        kb = KeyboardView(this, this)
        kb.setOnApplyWindowInsetsListener { v, insets ->
            // Android 15+ draws the keyboard under the navigation bar: keep the keys above it.
            @Suppress("DEPRECATION")
            v.setPadding(0, 0, 0, insets.systemWindowInsetBottom)
            insets
        }
        applyTheme()
        return kb
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (::kb.isInitialized) applyTheme()
    }

    override fun onStartInput(attribute: EditorInfo?, restarting: Boolean) {
        super.onStartInput(attribute, restarting)
        val field = "${attribute?.packageName}/${attribute?.fieldId}/${attribute?.inputType}"
        if (!restarting || field != lastField) {
            stopDictation()
            editorId++
            lastField = field
            committedPreview = ""
        }
        val type = attribute?.inputType ?: 0
        val cls = type and android.text.InputType.TYPE_MASK_CLASS
        val variation = type and android.text.InputType.TYPE_MASK_VARIATION
        secure = isPassword(cls, variation)
        applier.attach(currentInputConnection?.let { IcLink(it) }, editorId, forceCommitOnly = type == android.text.InputType.TYPE_NULL)
        pendingLayer = when {
            secure -> Layer.QWERTY
            cls == android.text.InputType.TYPE_CLASS_PHONE || cls == android.text.InputType.TYPE_CLASS_NUMBER -> Layer.PHONE
            else -> Layer.VOICE
        }
        enterLabel = enterLabelFor(attribute)
    }

    private var pendingLayer = Layer.VOICE
    private var enterLabel = "⏎"

    override fun onStartInputView(info: EditorInfo?, restarting: Boolean) {
        super.onStartInputView(info, restarting)
        kb.secure = secure
        kb.enterLabel = enterLabel
        if (!restarting) {
            committedPreview = ""
            kb.setPreview("", "")
        }
        kb.setMicState(if (hasMic()) MicState.IDLE else MicState.NEEDS_PERMISSION)
        kb.setLayer(pendingLayer)
        // ponytail: warm-up of the model on onStartInputView (plan-app §1.5) belongs to the engine.
    }

    override fun onFinishInput() {
        stopDictation()
        applier.attach(null, editorId)
        super.onFinishInput()
    }

    override fun onUpdateSelection(oldSelStart: Int, oldSelEnd: Int, newSelStart: Int, newSelEnd: Int, candidatesStart: Int, candidatesEnd: Int) {
        super.onUpdateSelection(oldSelStart, oldSelEnd, newSelStart, newSelEnd, candidatesStart, candidatesEnd)
        applier.onSelectionUpdate(newSelStart, candidatesStart, candidatesEnd)
    }

    // ------------------------------------------------------------------ editor info helpers

    private fun isPassword(cls: Int, variation: Int): Boolean {
        return when (cls) {
            android.text.InputType.TYPE_CLASS_TEXT -> variation == android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD ||
                variation == android.text.InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD ||
                variation == android.text.InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD
            android.text.InputType.TYPE_CLASS_NUMBER -> variation == android.text.InputType.TYPE_NUMBER_VARIATION_PASSWORD
            else -> false
        }
    }

    private fun enterLabelFor(info: EditorInfo?): String {
        val opts = info?.imeOptions ?: 0
        if (opts and EditorInfo.IME_FLAG_NO_ENTER_ACTION != 0) return "⏎"
        return when (opts and EditorInfo.IME_MASK_ACTION) {
            EditorInfo.IME_ACTION_GO -> "Go"
            EditorInfo.IME_ACTION_SEARCH -> "Search"
            EditorInfo.IME_ACTION_SEND -> "Send"
            EditorInfo.IME_ACTION_DONE -> "Done"
            EditorInfo.IME_ACTION_NEXT -> "Next"
            else -> "⏎"
        }
    }

    private fun hasMic() = checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    private fun debuggable() = applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0

    // ------------------------------------------------------------------ theme

    private fun applyTheme() {
        val night = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
        val hc = Settings.Secure.getInt(contentResolver, "high_text_contrast_enabled", 0) == 1
        val name = themeOverride ?: (if (hc) "hc-" else "") + (if (night) "dark" else "light")
        kb.setLook(Look(name, Tokens.byName(name)))
    }

    // ------------------------------------------------------------------ TextOps

    private fun apply(op: TextOp) {
        val ack = applier.apply(op)
        Log.i(TAG, "+${System.currentTimeMillis() - t0}ms $op -> $ack field=\"${currentInputConnection?.getTextBeforeCursor(60, 0)}\"")
        when (op) {
            is TextOp.Tentative -> kb.setPreview(committedPreview, op.text)
            is TextOp.Commit -> { committedPreview += op.stable; kb.setPreview(committedPreview, op.rest) }
            is TextOp.Clear -> kb.setPreview(committedPreview, "")
            else -> {}
        }
        if (ack is Ack.Fail) stopDictation() // §3.2: a failed delivery stops typing in this session
    }

    // ------------------------------------------------------------------ dictation (debug path)

    private fun modelsDir() = File(filesDir, "models")

    private fun session(): DebugDictation {
        dictation?.let { return it }
        return DebugDictation(
            models = modelsDir(),
            editorId = { editorId },
            onOp = { apply(it) },
            onLevel = { l -> main.post { if (::kb.isInitialized) kb.setLevel((l * 10f).coerceAtMost(1f)) } },
            onState = { s ->
                when {
                    s == "loading" -> kb.setMicState(MicState.LOADING, "Loading English model")
                    s == "listening" -> kb.setMicState(MicState.LISTENING)
                    s == "idle" -> { kb.setMicState(MicState.IDLE); kb.setLevel(0f) }
                    s.startsWith("error:") -> kb.setMicState(MicState.ERROR, "Model not installed")
                }
            },
        ).also { dictation = it }
    }

    private fun startDictation(fromMic: Boolean): Boolean {
        if (secure) return false
        t0 = System.currentTimeMillis()
        val d = session()
        if (fromMic) {
            val m = MicCapture { d.feed(it) }
            if (!m.start(this)) { kb.setMicState(MicState.NEEDS_PERMISSION); return false }
            mic = m
        }
        d.begin()
        return true
    }

    private fun stopDictation() {
        injecting = false
        mic?.stop(); mic = null
        dictation?.end()
    }

    // ------------------------------------------------------------------ KeyboardView.Listener

    override fun onMicTap() {
        if (secure) return
        if (kb.micState == MicState.LISTENING || kb.micState == MicState.LOADING) { stopDictation(); return }
        if (!hasMic()) {
            kb.setMicState(MicState.NEEDS_PERMISSION)
            startActivity(Intent(this, MicPermissionActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            return
        }
        startDictation(fromMic = true)
    }

    override fun onCommand(down: Boolean) {
        // ponytail: visual state only; the command capture window belongs to the engine (plan-app §4.3).
        if (down && kb.micState == MicState.LISTENING) kb.setMicState(MicState.COMMAND)
        else if (!down && kb.micState == MicState.COMMAND) kb.setMicState(MicState.LISTENING)
    }

    override fun onChar(s: String) {
        stopDictation()
        currentInputConnection?.commitText(s, 1)
    }

    override fun onBackspace() {
        stopDictation()
        sendDownUp(KeyEvent.KEYCODE_DEL)
    }

    override fun onEnter() {
        stopDictation()
        val info = currentInputEditorInfo
        val action = (info?.imeOptions ?: 0) and EditorInfo.IME_MASK_ACTION
        val noAction = (info?.imeOptions ?: 0) and EditorInfo.IME_FLAG_NO_ENTER_ACTION != 0
        if (!noAction && action != EditorInfo.IME_ACTION_NONE && action != EditorInfo.IME_ACTION_UNSPECIFIED) {
            currentInputConnection?.performEditorAction(action)
        } else sendDownUp(KeyEvent.KEYCODE_ENTER)
    }

    override fun onOpenApp() {
        packageManager.getLaunchIntentForPackage(packageName)?.let {
            it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            startActivity(it)
        }
    }

    override fun onSwitchKeyboard() {
        stopDictation()
        val ok = Build.VERSION.SDK_INT >= 28 && switchToPreviousInputMethod()
        if (!ok) (getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager).showInputMethodPicker()
    }

    override fun onLayer(l: Layer) {
        stopDictation()
        kb.setLayer(l)
    }

    private fun sendDownUp(code: Int) {
        val ic = currentInputConnection ?: return
        ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code))
        ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
    }

    // ------------------------------------------------------------------ debug receiver (debuggable builds only)

    private val debugReceiver = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) {
            i.getStringExtra("theme")?.let { themeOverride = it.ifEmpty { null }; if (::kb.isInitialized) applyTheme() }
            i.getStringExtra("layer")?.let { kb.setLayer(Layer.valueOf(it)) }
            i.getStringExtra("preview")?.let { kb.setPreview(it, i.getStringExtra("tentative") ?: "") }
            i.getStringExtra("mic")?.let { m ->
                when (m) {
                    "listening" -> kb.setMicState(MicState.LISTENING)
                    "command" -> kb.setMicState(MicState.COMMAND)
                    "permission" -> kb.setMicState(MicState.NEEDS_PERMISSION)
                    else -> kb.setMicState(MicState.IDLE)
                }
            }
            if (i.hasExtra("level")) kb.setLevel(i.getFloatExtra("level", 0f))
            i.getStringExtra("feed")?.let { feed(File(it), i.getFloatExtra("rt", 4f)) }
        }
    }

    private fun registerDebugReceiver() {
        val f = IntentFilter(DEBUG_ACTION)
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(debugReceiver, f, Context.RECEIVER_EXPORTED)
        else @Suppress("UnspecifiedRegisterReceiverFlag") registerReceiver(debugReceiver, f)
    }

    /** Debug: plays a WAV into the recognizer as if it came from the mic (`-no-audio` emulator has no host mic). */
    private fun feed(wav: File, speed: Float) {
        if (!startDictation(fromMic = false)) return
        injecting = true
        Thread({
            val d = dictation ?: return@Thread
            val x = Sherpa.normalised(Sherpa.readWav(wav)) + FloatArray(Sherpa.RATE) // a second of silence closes the utterance
            val step = Sherpa.RATE / 20
            var i = 0
            while (i < x.size && injecting) {
                d.feed(x.copyOfRange(i, minOf(x.size, i + step)))
                i += step
                Thread.sleep((50 / speed).toLong())
            }
            if (injecting) main.post { stopDictation() }
        }, "tt-feed").start()
    }

    companion object {
        const val TAG = "TTIme"
        const val DEBUG_ACTION = "org.talktype.ime.DEBUG"
    }
}
