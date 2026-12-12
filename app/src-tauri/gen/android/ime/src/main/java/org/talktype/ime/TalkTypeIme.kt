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
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import java.io.File
import java.util.concurrent.Executors
import uniffi.talktype_ffi.CommandAction
import uniffi.talktype_ffi.Engine
import uniffi.talktype_ffi.EngineFault
import uniffi.talktype_ffi.EngineState
import uniffi.talktype_ffi.StatusEvent
import uniffi.talktype_ffi.StatusListener
import uniffi.talktype_ffi.translateProbe
import uniffi.talktype_ffi.translationPacks
import android.os.Debug
import android.widget.PopupMenu

/**
 * The TalkType keyboard service. Owns the keyboard view, the [TextOpsApplier] for the focused editor and the
 * mic/dictation session. Dictation is the Rust engine (core/talktype-ffi, through UniFFI): audio goes in with
 * [Engine.push], text comes back as ops through [EngineSink] into the [TextOpsApplier], everything else
 * (level, tentative text, command results) as [StatusEvent]s.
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
    private var tr = TranslationState()
    private lateinit var engine: Engine
    private lateinit var sink: EngineSink
    private var mic: MicCapture? = null
    private var dictating = false
    private var sessionPending = false
    private var sessionListening = false
    private var sessionEditor = 0L
    private var commandOnly = false
    private var holdDown = false
    private var commandReady = false
    private var earlyRelease: Pair<Long, String?>? = null
    private var heldDebugText: String? = null
    private var destroyed = false
    @Volatile private var feedThread: Thread? = null
    private val feedLock = Any()
    private var idleUnloadMs = IDLE_UNLOAD_MS
    /** One thread for everything that waits on the engine (load, start): never the main thread. */
    private val bg = Executors.newSingleThreadExecutor { Thread(it, "tt-engine-call") }
    private val unload = Runnable { if (!sessionPending) bg.execute { engine.unload(); Log.i(TAG, "models unloaded (idle)") } }

    // ------------------------------------------------------------------ lifecycle

    override fun onCreate() {
        super.onCreate()
        if (debuggable()) registerDebugReceiver()
        tr = TranslationSettings.read(applicationInfo.dataDir)
        sink = EngineSink(applier, main) { op, ack ->
            if (debuggable()) Log.i(TAG, "$op -> $ack field=\"${currentInputConnection?.getTextBeforeCursor(160, 0)}\"")
        }
        engine = Engine(modelsDir().path, "en", sink, object : StatusListener {
            override fun onStatus(status: StatusEvent) { main.post { onEngineStatus(status) } }
        }, MicCapture.CHUNK_SAMPLES.toUInt())
    }

    override fun onDestroy() {
        destroyed = true
        if (debuggable()) unregisterReceiver(debugReceiver)
        stopDictation("service destroyed")
        sink.editor = 0
        main.removeCallbacks(unload)
        main.removeCallbacks(clearFlash)
        bg.execute { engine.close() }
        bg.shutdown()
        super.onDestroy()
    }

    override fun onCreateInputView(): View {
        kb = KeyboardView(this, this)
        kb.setOnApplyWindowInsetsListener { _, insets ->
            kb.applySystemInsets(insets)
            insets
        }
        applyTheme()
        return kb
    }

    override fun onComputeInsets(outInsets: Insets) {
        super.onComputeInsets(outInsets)
        if (::kb.isInitialized) kb.computeInsets(outInsets, window?.window?.decorView)
    }

    override fun onEvaluateFullscreenMode(): Boolean =
        if (::kb.isInitialized && kb.isFloating) false else super.onEvaluateFullscreenMode()

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (::kb.isInitialized) applyTheme()
    }

    override fun onStartInput(attribute: EditorInfo?, restarting: Boolean) {
        super.onStartInput(attribute, restarting)
        val field = "${attribute?.packageName}/${attribute?.fieldId}/${attribute?.inputType}"
        if (!restarting || field != lastField) {
            stopDictation("new input field (restarting=$restarting)")
            editorId++
            lastField = field
            committedPreview = ""
        }
        val type = attribute?.inputType ?: 0
        val cls = type and android.text.InputType.TYPE_MASK_CLASS
        val variation = type and android.text.InputType.TYPE_MASK_VARIATION
        secure = isPassword(cls, variation)
        sink.editor = if (secure) 0 else editorId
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
        // The companion may have changed the mode or target, or downloaded a pack, since the keyboard last opened.
        refreshTranslation(reload = true)
        // Warm-up (plan §1.5): the models load now, so the mic pad answers at once; 5 minutes idle unloads them.
        scheduleUnload()
    }

    override fun onFinishInputView(finishingInput: Boolean) {
        stopDictation("input view finished")
        super.onFinishInputView(finishingInput)
    }

    override fun onFinishInput() {
        stopDictation("input finished")
        sink.editor = 0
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

    // ------------------------------------------------------------------ engine

    private fun modelsDir() = File(filesDir, "models")

    private fun scheduleUnload() {
        main.removeCallbacks(unload)
        main.postDelayed(unload, idleUnloadMs)
    }

    private fun ensureBundledModels() {
        if (!BundledModels.needsInstall(this)) return
        BundledModels.ensureInstalled(this) { done, total ->
            val pct = if (total > 0) (done * 100 / total).toInt() else 0
            main.post {
                if (!destroyed && ::kb.isInitialized && !commandOnly) {
                    kb.setMicState(MicState.LOADING, "Installing English models… $pct%")
                }
            }
        }
    }

    /** The engine's translation target for `state`, or null for plain dictation (also while its pack is missing). */
    private fun engineTarget(state: TranslationState) = if (state.on && !state.missing) state.target.code else null

    /**
     * Re-reads the companion's choice (`reload`) and which packs are downloaded, tells the keyboard, and
     * (re)loads the engine for it. Off the main thread: the pack check verifies the catalogue.
     */
    private fun refreshTranslation(reload: Boolean = false) {
        val dir = applicationInfo.dataDir
        val saved = if (reload) TranslationSettings.read(dir) else tr
        bg.execute {
            val installed = translationPacks(modelsDir().path).filter { it.installed }.map { it.code }.toSet()
            main.post {
                if (destroyed || !::kb.isInitialized) return@post
                val before = tr
                tr = saved.copy(installed = installed)
                kb.setTranslation(tr)
                if (tr.on != before.on || tr.target != before.target) { stopDictation("translation settings changed"); committedPreview = ""; original = ""; kb.setPreview("", "") }
                if (!secure) warmUp()
            }
        }
    }

    private var original = ""

    private fun saveTranslation() {
        val state = tr
        bg.execute { runCatching { TranslationSettings.write(applicationInfo.dataDir, state) } }
    }

    private fun warmUp() {
        if (engine.isLoaded() && engineTarget(tr) == loadedTarget) return
        val target = engineTarget(tr)
        bg.execute {
            val t = System.currentTimeMillis()
            try {
                ensureBundledModels()
                engine.setTranslation(target)
                loadedTarget = target
                engine.load()
                Log.i(TAG, "models loaded in ${System.currentTimeMillis() - t} ms")
            } catch (e: Exception) {
                Log.w(TAG, "warm-up failed: ${e.message}")
            }
        }
    }

    /** The target the engine was last told, so a changed one reloads. Only touched on [bg]/main in order. */
    @Volatile private var loadedTarget: String? = null

    private fun flash(text: String, committed: String = committedPreview) {
        kb.setPreview(committed, text)
        main.removeCallbacks(clearFlash)
        main.postDelayed(clearFlash, 2500)
    }

    private val clearFlash = Runnable { if (::kb.isInitialized) kb.setPreview(committedPreview, "") }

    private fun onEngineStatus(e: StatusEvent) {
        if (destroyed || !::kb.isInitialized) return
        if (e !is StatusEvent.State && sessionPending && sessionEditor != sink.editor) return
        when (e) {
            is StatusEvent.Level -> kb.setLevel(e.level)
            is StatusEvent.State -> when (val st = e.state) {
                is EngineState.Loading -> if (!commandOnly) kb.setMicState(MicState.LOADING, "Loading ${st.language} model")
                is EngineState.Idle -> {
                    if (sessionListening) {
                        sessionListening = false
                        sessionPending = false
                        dictating = false
                        stopDictation("engine idle")
                    }
                    if (!sessionPending) {
                        kb.setMicState(if (hasMic()) MicState.IDLE else MicState.NEEDS_PERMISSION)
                        kb.setLevel(0f)
                    }
                }
                is EngineState.Listening -> {
                    sessionListening = true
                    if (dictating && !commandOnly) kb.setMicState(MicState.LISTENING)
                }
                is EngineState.Command -> {
                    sessionListening = true
                    if (dictating) kb.setMicState(MicState.COMMAND)
                }
                is EngineState.Finishing -> {}
            }
            is StatusEvent.Tentative -> kb.setPreview(committedPreview, e.text)
            is StatusEvent.Commit -> { committedPreview += e.text; kb.setPreview(committedPreview, "") }
            is StatusEvent.Original -> { original = e.source; kb.setOriginal(e.source) }
            is StatusEvent.TranslationFailed -> { original = e.source; kb.setOriginal(e.source); flash("Translation failed: nothing typed (${e.error})") }
            is StatusEvent.Erased -> { committedPreview = committedPreview.removeSuffix(e.text); flash("Erased") }
            is StatusEvent.PutBack -> { committedPreview += e.text; flash("Put back") }
            is StatusEvent.LineBreak -> { committedPreview += "\n"; flash("Line break") }
            is StatusEvent.Refused -> flash(e.reason)
            is StatusEvent.CommandCancelled -> flash("Command cancelled: ${e.reason}")
            is StatusEvent.NotACommand -> flash("Not a command (heard: \"${e.heard}\")", committed = "")
            is StatusEvent.NotTyped -> flash("Not typed: ${e.text}")
            is StatusEvent.Stopped -> { flash("Stopped"); stopDictation("stop command") }
            is StatusEvent.Error -> {
                Log.w(TAG, "engine error ${e.fault}: ${e.message}")
                when (e.fault) {
                    EngineFault.MODEL_MISSING ->
                        if (tr.on) { tr = tr.copy(installed = (tr.installed ?: emptySet()) - tr.target.code); kb.setTranslation(tr); kb.setMicState(MicState.IDLE) }
                        else kb.setMicState(MicState.ERROR, "Model not installed")
                    EngineFault.DELIVERY -> { flash("Typing stopped"); stopDictation("delivery error: ${e.message}") }
                    else -> flash(e.message)
                }
            }
            else -> Unit
        }
        if (debuggable() && e !is StatusEvent.Level) Log.d(TAG, "status $e")
    }

    /** Loads (if needed) and starts a session on the engine thread, then `onReady` runs on the main thread. */
    private fun startDictation(command: Boolean = false, onReady: () -> Unit): Boolean {
        if (secure || sessionPending || sink.editor == 0L || !::kb.isInitialized) return false
        if (tr.missing) { announceMissingPack(); return false }
        val editor = sink.editor
        val target = engineTarget(tr)
        sessionEditor = editor
        sessionPending = true
        dictating = true
        commandOnly = command
        main.removeCallbacks(unload)
        bg.execute {
            try {
                ensureBundledModels()
                engine.setTranslation(target)
                loadedTarget = target
                engine.load()
                engine.start(editor, command)
                main.post { if (!destroyed && dictating && sink.editor == editor) onReady() }
            } catch (e: Exception) {
                Log.w(TAG, "start failed: ${e.message}")
                main.post {
                    if (!destroyed) {
                        dictating = false
                        sessionPending = false
                        stopDictation("start failed")
                        if (sink.editor == editor) kb.setMicState(MicState.ERROR, "Could not start dictation")
                        scheduleUnload()
                    }
                }
            }
        }
        return true
    }

    /** Translation is on but its pack is not downloaded: say so, type nothing. The preview strip says it too. */
    private fun announceMissingPack() {
        Log.i(TAG, "translation pack missing: ${tr.target.code}")
        kb.setPreview("", "")
        kb.setTranslation(tr)
        kb.setMicState(MicState.IDLE)
    }

    private fun startMic(deferFrames: Boolean = false, commandDownNs: Long = 0): Boolean {
        lateinit var capture: MicCapture
        capture = MicCapture(deferFrames, ::pushAudio) {
            main.post {
                if (mic === capture) {
                    stopDictation("microphone lost")
                    kb.setMicState(MicState.ERROR, "Microphone unavailable")
                }
            }
        }
        if (commandDownNs > 0) capture.commandDown(commandDownNs)
        if (capture.start(this)) {
            mic = capture
            return true
        }
        stopDictation("microphone failed to start")
        kb.setMicState(MicState.ERROR, "Microphone unavailable")
        return false
    }

    private fun pushAudio(samples: FloatArray, capturedNs: Long) {
        val age = (System.nanoTime() - capturedNs).coerceAtLeast(0L)
        engine.push(samples.asList(), capturedNs.toULong(), age.toULong())
    }

    private fun stopDictation(why: String = "unspecified") {
        if (dictating || mic != null || feedThread != null) Log.i(TAG, "session end: $why")
        holdDown = false
        commandOnly = false
        commandReady = false
        earlyRelease = null
        heldDebugText = null
        synchronized(feedLock) {
            feedThread?.interrupt()
            feedThread = null
        }
        mic?.stop()
        mic = null
        if (dictating) {
            dictating = false
            // Order stop after load/start even when the pad is tapped while loading.
            bg.execute { engine.stop() }
        }
        if (::kb.isInitialized) scheduleUnload()
    }

    // ------------------------------------------------------------------ KeyboardView.Listener

    override fun onMicTap() {
        if (secure) {
            if (debuggable()) Log.i(TAG, "mic refused in password field")
            return
        }
        if (holdDown) return
        if (dictating) { stopDictation("mic button"); return }
        if (!hasMic()) {
            requestMicPermission()
            return
        }
        if (tr.missing) { announceMissingPack(); return }
        if (startDictation { startMic() } && !engine.isLoaded()) {
            kb.setMicState(MicState.LOADING, "Loading English model")
        }
    }

    private fun requestMicPermission() {
        kb.setMicState(MicState.NEEDS_PERMISSION)
        startActivity(Intent(this, MicPermissionActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    override fun onCommand(edge: CommandEdge, atNs: Long) {
        if (secure) return
        when (edge) {
            CommandEdge.DOWN -> beginHold(atNs)
            CommandEdge.UP -> {
                if (!holdDown) return
                holdDown = false
                val said = heldDebugText
                heldDebugText = null
                if (commandOnly && !commandReady) {
                    earlyRelease = atNs to said
                } else {
                    engine.commandKey(CommandAction.UP, atNs.toULong(), said)
                }
                if (commandOnly) mic?.finishAt(atNs)
            }
            CommandEdge.CANCEL -> {
                if (!holdDown) return
                holdDown = false
                heldDebugText = null
                if (commandOnly) stopDictation("hold cancelled")
                else engine.commandKey(CommandAction.CANCEL, atNs.toULong(), null)
            }
        }
    }

    private fun beginHold(atNs: Long) {
        if (holdDown || commandOnly || (sessionPending && !dictating)) return
        if (dictating) {
            if (!sessionListening) return
            if (mic == null && feedThread == null) {
                if (!hasMic()) { requestMicPermission(); return }
                if (!startMic()) return
            }
            holdDown = true
            mic?.commandDown(atNs)
            engine.commandKey(CommandAction.DOWN, atNs.toULong(), null)
            kb.setMicState(MicState.COMMAND)
            return
        }
        if (!hasMic()) {
            requestMicPermission()
            return
        }
        if (!startDictation(command = true) {
            commandReady = true
            earlyRelease?.let { (time, said) ->
                engine.commandKey(CommandAction.UP, time.toULong(), said)
            }
            earlyRelease = null
            mic?.activate()
        }) return

        holdDown = true
        if (startMic(deferFrames = true, commandDownNs = atNs)) {
            kb.setMicState(MicState.COMMAND)
        }
    }

    override fun onChar(s: String) {
        stopDictation("key pressed")
        currentInputConnection?.commitText(s, 1)
    }

    override fun onBackspace() {
        stopDictation("key pressed")
        sendDownUp(KeyEvent.KEYCODE_DEL)
    }

    override fun onEnter() {
        stopDictation("key pressed")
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
        stopDictation("keyboard switched")
        val ok = Build.VERSION.SDK_INT >= 28 && switchToPreviousInputMethod()
        if (!ok) (getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager).showInputMethodPicker()
    }

    override fun onTranslateToggle() {
        stopDictation("translation toggled")
        tr = tr.copy(on = !tr.on)
        committedPreview = ""
        original = ""
        kb.setPreview("", "")
        kb.setTranslation(tr)
        saveTranslation()
        refreshTranslation()
    }

    override fun onTranslateTarget(anchor: View) {
        val menu = PopupMenu(this, anchor)
        TARGETS.forEachIndexed { i, t ->
            menu.menu.add(0, i, i, if (tr.installed?.contains(t.code) != false) t.name else "${t.name} ↓").apply { isCheckable = true; isChecked = t == tr.target }
        }
        menu.setOnMenuItemClickListener { item ->
            setTarget(TARGETS[item.itemId])
            true
        }
        runCatching { menu.show() }.onFailure {
            // No popup window in this host: step to the next target instead.
            setTarget(TARGETS[(TARGETS.indexOf(tr.target) + 1) % TARGETS.size])
        }
    }

    private fun setTarget(target: Target) {
        stopDictation("translation target changed")
        tr = tr.copy(target = target)
        committedPreview = ""
        original = ""
        kb.setPreview("", "")
        kb.setTranslation(tr)
        saveTranslation()
        refreshTranslation()
    }

    override fun onLayer(l: Layer) {
        stopDictation("layer changed")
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
            if (i.hasExtra("perf_report")) engine.perfReport()
            if (!::kb.isInitialized) return
            i.getStringExtra("theme")?.let { themeOverride = it.ifEmpty { null }; applyTheme() }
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
            i.getStringExtra("feed")?.let {
                feed(File(it), i.getFloatExtra("rt", 4f), i.getBooleanExtra("keep", false), parseHolds(i.getStringExtra("holds")))
            }
            if (i.hasExtra("tap_mic")) onMicTap()
            if (i.hasExtra("cmd_down")) onCommand(CommandEdge.DOWN, System.nanoTime())
            if (holdDown && !secure) {
                i.getStringExtra("held_cmd")?.let { heldDebugText = it }
            }
            if (dictating && sessionListening && !secure && !holdDown && !commandOnly) {
                i.getStringExtra("cmd")?.let { engine.testCommand(it) }
                if (i.hasExtra("undo")) engine.undo()
            }
            if (i.hasExtra("cmd_up")) onCommand(CommandEdge.UP, System.nanoTime())
            if (i.hasExtra("stop")) stopDictation("debug stop")
            if (i.hasExtra("idle_ms")) { idleUnloadMs = i.getLongExtra("idle_ms", IDLE_UNLOAD_MS); scheduleUnload() }
            i.getStringExtra("translate")?.let { code ->
                tr = tr.copy(on = code != "off", target = targetByCode(code) ?: tr.target)
                kb.setTranslation(tr)
                saveTranslation()
                refreshTranslation()
            }
            i.getStringExtra("probe")?.let { spec ->
                // from|to|text: translate with freshly loaded packs and log the times (TTPerf) and the result.
                val (from, to, text) = spec.split("|", limit = 3)
                bg.execute { Log.i(TAG, "probe $from->$to: ${runCatching { translateProbe(modelsDir().path, from, to, text) }}") }
            }
            if (i.hasExtra("pss")) Log.i(TAG, "pss_kb=${Debug.getPss()} loaded=${engine.isLoaded()} target=$loadedTarget")
            if (i.hasExtra("unload")) bg.execute { engine.unload() }
            if (i.hasExtra("load")) warmUp()
        }
    }

    private fun registerDebugReceiver() {
        val f = IntentFilter(DEBUG_ACTION)
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(debugReceiver, f, Context.RECEIVER_EXPORTED)
        else @Suppress("UnspecifiedRegisterReceiverFlag") registerReceiver(debugReceiver, f)
    }

    /**
     * Debug: plays a WAV into the engine as if it came from the mic (the `-no-audio` emulator has no host mic).
     * `speed` is the multiple of real time; 0 pushes it all at once (to measure the engine's own speed).
     */
    private fun feed(wav: File, speed: Float, keep: Boolean, holds: List<Pair<Double, Double>> = emptyList()) {
        if (secure) {
            Log.i(TAG, "clip refused in password field")
            return
        }
        if (feedThread != null || mic != null || commandOnly) return
        if (dictating && sessionListening) {
            playClip(wav, speed, keep, holds)
        } else if (startDictation { playClip(wav, speed, keep, holds) } && !engine.isLoaded()) {
            kb.setMicState(MicState.LOADING, "Loading English model")
        }
    }

    /** Debug: `holds` is "down:up,down:up" in seconds of the clip, the HOLD CMD pad pressed and released at those audio times. */
    private fun parseHolds(text: String?): List<Pair<Double, Double>> =
        text.orEmpty().split(",").filter { it.contains(":") }.map { it.substringBefore(":").toDouble() to it.substringAfter(":").toDouble() }

    private fun playClip(wav: File, speed: Float, keep: Boolean, holds: List<Pair<Double, Double>> = emptyList()) {
        val thread = Thread({
            val current = Thread.currentThread()
            try {
                val samples = Wav.readWav(wav) + FloatArray(Wav.RATE) // silence closes the utterance
                val started = SystemClock.elapsedRealtime()
                val startNs = System.nanoTime()
                val step = MicCapture.CHUNK_SAMPLES
                val edges = ArrayDeque(holds.flatMap { listOf(it.first to CommandEdge.DOWN, it.second to CommandEdge.UP) })
                for (i in samples.indices step step) {
                    if (feedThread !== current) break
                    val end = minOf(samples.size, i + step)
                    val captured = if (speed > 0) {
                        startNs + (end * MicCapture.NS_PER_SAMPLE / speed.toDouble()).toLong()
                    } else System.nanoTime()
                    while (edges.isNotEmpty() && edges.first().first * Wav.RATE <= end) {
                        val (at, edge) = edges.removeFirst()
                        val atNs = startNs + (at * 1e9 / speed.toDouble()).toLong()
                        main.post { onCommand(edge, atNs) }
                    }
                    val wait = captured - System.nanoTime()
                    if (wait > 0) Thread.sleep(wait / 1_000_000, (wait % 1_000_000).toInt())
                    val sent = synchronized(feedLock) {
                        if (feedThread !== current) {
                            false
                        } else {
                            pushAudio(samples.copyOfRange(i, end), captured)
                            true
                        }
                    }
                    if (!sent) break
                }
                if (feedThread === current) {
                    engine.awaitAudio()
                    val ms = SystemClock.elapsedRealtime() - started
                    val seconds = samples.size.toDouble() / Wav.RATE
                    Log.i(TAG, "clip done: ${ms} ms for %.2f s of audio, RTF %.3f".format(seconds, ms / 1000.0 / seconds))
                }
            } catch (_: InterruptedException) {
                // Stop or focus change.
            } catch (e: Exception) {
                Log.w(TAG, "clip failed", e)
            } finally {
                main.post {
                    if (feedThread === current) {
                        feedThread = null
                        if (!keep) stopDictation("clip finished")
                    }
                }
            }
        }, "tt-feed")
        feedThread = thread
        thread.start()
    }

    companion object {
        const val TAG = "TTIme"
        const val DEBUG_ACTION = "org.talktype.ime.DEBUG"
        const val IDLE_UNLOAD_MS = 5 * 60 * 1000L // plan-app §1.5
    }
}
