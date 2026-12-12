package org.talktype.ime

import android.annotation.SuppressLint
import android.content.Context
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Rect
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.inputmethodservice.InputMethodService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView

enum class Layer { VOICE, QWERTY, SYMBOLS, PHONE }
enum class MicState { IDLE, LOADING, FINISHING, LISTENING, COMMAND, NEEDS_PERMISSION, ERROR }

/**
 * The keyboard, drawn with plain Views (it must render instantly every time it appears).
 *
 * Supports two presentation modes for the voice layer:
 *  - Floating (default): transparent full-screen [FloatingOverlayView] with a 56 dp draggable mic bubble and
 *    expandable compact card; reports zero content insets and touchable region via [computeInsets].
 *  - Docked: the 4-bar voice console (plan-ui §4.1) with an Unpin button to return to floating mode.
 *
 * Password, phone/number, and basic typing layers (QWERTY / 123) always use docked mode.
 */
class KeyboardView(ctx: Context, private val listener: Listener) : FrameLayout(ctx) {
    interface Listener {
        fun onMicTap()
        fun onCommand(edge: CommandEdge, atNs: Long)
        fun onChar(s: String)
        fun onBackspace()
        fun onEnter()
        fun onOpenApp()
        fun onSwitchKeyboard()
        fun onLayer(l: Layer)
        fun onTranslateToggle()
        fun onTranslateTarget(anchor: View)
    }

    private val prefs = ctx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private var docked = prefs.getBoolean(PREF_DOCKED, false)

    private var look = Look("light", Tokens.light)
    var layer = Layer.VOICE
        private set
    var micState = MicState.IDLE
        private set
    private var micLabel = ""
    var secure = false // password field: no mic, typing layer, lock notice
    var enterLabel = "⏎"
    var langChip = "EN"
    private var committed = ""
    private var tentative = ""
    private var original = ""
    var translation = TranslationState()
        private set
    private var level = 0f
    private var shift = 0 // 0 off, 1 once, 2 caps lock

    private val safeInsets = Rect()
    private var floatingView: FloatingOverlayView? = null
    private var vu: VuMeter? = null
    private var preview: TextView? = null
    private var micPad: View? = null
    private var commandPad: LinearLayout? = null
    private var commandTouch: CommandPadTouch? = null
    private var dockedLookPending = false
    private val handler = Handler(Looper.getMainLooper())

    /** True when currently displaying the floating bubble/card instead of a docked bottom panel. */
    val isFloating: Boolean
        get() = FloatingGeometry.shouldFloat(docked, secure, layer)

    fun setLook(l: Look) {
        look = l
        if (isFloating && floatingView != null) {
            floatingView?.setLook(l)
        } else if (commandTouch?.active == true) {
            dockedLookPending = true
        } else {
            rebuild()
        }
    }

    fun setLayer(l: Layer) {
        val wasFloating = isFloating
        layer = l
        if (isFloating && wasFloating && floatingView != null) {
            floatingView?.collapse(immediate = true)
            floatingView?.setMeta(langChip, enterLabel)
            floatingView?.setMicState(micState, micLabel)
            floatingView?.setPreview(committed, tentative)
            floatingView?.setTranslation(translation, original)
            requestLayout()
        } else {
            rebuild()
        }
    }

    fun setDocked(value: Boolean) {
        if (docked == value) return
        docked = value
        prefs.edit().putBoolean(PREF_DOCKED, value).apply()
        rebuild()
    }

    fun setMicState(s: MicState, label: String = "") {
        if (micState == s && micLabel == label) return
        micState = s
        micLabel = label
        if (isFloating && floatingView != null) {
            floatingView?.setMicState(s, label)
            return
        }
        commandPad?.let(::renderCommandPad)
        val previous = micPad ?: return
        val row = previous.parent as? LinearLayout ?: return
        // Update the sibling mic pad without detaching the command touch target.
        val params = previous.layoutParams
        row.removeView(previous)
        vu = null
        row.addView(micPadView(), params)
    }

    /** Translation on/off, the target and which packs are downloaded: the bar and the preview follow. */
    fun setTranslation(state: TranslationState) {
        if (translation == state) return
        val barChanged = translation.on != state.on || translation.target != state.target || translation.missing != state.missing
        translation = state
        if (isFloating && floatingView != null) {
            floatingView?.setTranslation(state, original)
        } else if (barChanged && commandTouch?.active != true) {
            rebuild()
        } else {
            preview?.let { renderPreview(it) }
        }
    }

    /** The source-language text of the segment just translated (translation mode's first preview line). */
    fun setOriginal(text: String) {
        original = text
        if (isFloating && floatingView != null) floatingView?.setTranslation(translation, original)
        else preview?.let { renderPreview(it) }
    }

    fun setPreview(committedText: String, tentativeText: String) {
        committed = committedText
        tentative = tentativeText
        if (isFloating && floatingView != null) {
            floatingView?.setPreview(committedText, tentativeText)
        } else {
            preview?.let { renderPreview(it) }
        }
    }

    fun setLevel(v: Float) {
        level = v
        if (isFloating && floatingView != null) {
            floatingView?.setLevel(v)
        } else {
            vu?.level = v
        }
    }

    fun applySystemInsets(insets: WindowInsets) {
        if (Build.VERSION.SDK_INT >= 30) {
            val sys = insets.getInsetsIgnoringVisibility(
                WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
            )
            safeInsets.set(sys.left, sys.top, sys.right, sys.bottom)
        } else {
            @Suppress("DEPRECATION")
            safeInsets.set(
                insets.systemWindowInsetLeft,
                insets.systemWindowInsetTop,
                insets.systemWindowInsetRight,
                insets.systemWindowInsetBottom,
            )
        }
        applyPaddingForMode()
        floatingView?.setSafeInsets(safeInsets)
    }

    fun computeInsets(outInsets: InputMethodService.Insets, decorView: View?) {
        if (isFloating) {
            floatingView?.fillInsets(outInsets, decorView)
        }
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        if (isFloating) {
            val h = when (MeasureSpec.getMode(heightMeasureSpec)) {
                MeasureSpec.EXACTLY -> MeasureSpec.getSize(heightMeasureSpec)
                MeasureSpec.AT_MOST -> minOf(screenHeightPx(), MeasureSpec.getSize(heightMeasureSpec))
                else -> screenHeightPx()
            }
            super.onMeasure(widthMeasureSpec, MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY))
        } else {
            super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        floatingView?.onOrientationChanged(newConfig.orientation)
    }

    private fun screenHeightPx(): Int = if (Build.VERSION.SDK_INT >= 30) {
        context.getSystemService(WindowManager::class.java).currentWindowMetrics.bounds.height()
    } else {
        resources.displayMetrics.heightPixels
    }

    private fun applyPaddingForMode() {
        if (isFloating) {
            setPadding(0, 0, 0, 0)
        } else {
            // Android 15+ draws the docked keyboard under the navigation bar: keep the keys above it.
            setPadding(safeInsets.left, 0, safeInsets.right, safeInsets.bottom)
        }
    }

    private fun d(v: Float) = context.dp(v)

    private fun rebuild() {
        removeAllViews()
        vu = null; preview = null; micPad = null
        commandPad = null
        commandTouch = null
        dockedLookPending = false
        applyPaddingForMode()

        if (isFloating) {
            setBackgroundColor(Color.TRANSPARENT)
            val fv = FloatingOverlayView(
                ctx = context,
                prefs = prefs,
                listener = listener,
                onPin = { setDocked(true) },
                onInsetsChanged = { requestLayout() },
            ).apply {
                setSafeInsets(safeInsets)
                setLook(look)
                setMeta(langChip, enterLabel)
                setMicState(micState, micLabel)
                setLevel(level)
                setPreview(committed, tentative)
                setTranslation(translation, original)
            }
            floatingView = fv
            addView(fv, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
            requestLayout()
            return
        }

        floatingView = null
        val p = look.p
        setBackgroundColor(p.bgCanvas)
        val col = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(d(4f), d(4f), d(4f), d(6f))
        }
        when {
            layer == Layer.VOICE && !secure -> voiceLayer(col)
            layer == Layer.PHONE -> phoneLayer(col)
            else -> typingLayer(col)
        }
        addView(col, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT))
        requestLayout()
    }

    // ---------------------------------------------------------------- Layer 1

    private fun row(h: Float, parent: LinearLayout, gutterTop: Float = 6f): LinearLayout =
        LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            parent.addView(this, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, d(h)).apply { topMargin = d(gutterTop) })
        }

    private fun voiceLayer(col: LinearLayout) {
        val p = look.p
        // Bar 1: mode chip, utility
        val bar1 = row(48f, col, 0f)
        val chip = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(d(10f), 0, d(10f), 0)
            background = keycap(context, look, p.bgSurface, p.borderControl, look.border)
            contentDescription = "Language $langChip. Opens TalkType settings"
            isClickable = true
            setOnClickListener { listener.onOpenApp() }
        }
        chip.addView(MicGlyph(context, p.textPrimary, false), LinearLayout.LayoutParams(d(18f), d(20f)))
        chip.addView(TextView(context).apply {
            text = "  $langChip ▾"; textSize = Tokens.TYPE_BADGE_MONO_SP + 2; typeface = Typeface.MONOSPACE
            setTypeface(Typeface.MONOSPACE, Typeface.BOLD); setTextColor(p.textPrimary)
        })
        bar1.addView(chip, LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, d(Tokens.TOUCH_MIN.toFloat())).apply { marginEnd = d(4f) })
        bar1.addView(View(context), LinearLayout.LayoutParams(0, 1, 1f))
        bar1.addView(unpinKey(), LinearLayout.LayoutParams(d(48f), d(48f)).apply { marginEnd = d(4f) })
        bar1.addView(gearKey(), LinearLayout.LayoutParams(d(48f), d(48f)).apply { marginEnd = d(4f) })
        bar1.addView(utilKey("⌨︎", "Switch keyboard") { listener.onSwitchKeyboard() }, LinearLayout.LayoutParams(d(48f), d(48f)))

        // Translation row: switch + target chip (docked panel; the floating card has the same)
        val barT = translateBar(context, look, translation, { listener.onTranslateToggle() }, { listener.onTranslateTarget(it) })
        col.addView(barT, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, d(48f)).apply { topMargin = d(6f) })

        // Bar 2: preview strip
        val bengali = BENGALI.containsMatchIn(committed + tentative + original)
        val stripH = if (bengali || translation.on) 72f else 60f
        val bar2 = row(stripH, col)
        val tv = TextView(context).apply {
            maxLines = 2
            gravity = Gravity.CENTER_VERTICAL
            setPadding(d(10f), d(Tokens.SPACE_0_75), d(10f), d(Tokens.SPACE_0_75))
            textSize = Tokens.TYPE_PREVIEW_SP
            val lh = if (bengali) 24f else 22f
            val fm = paint.fontMetricsInt
            setLineSpacing(maxOf(0f, context.dpf(lh) - (fm.descent - fm.ascent + fm.leading)), 1f)
            background = GradientDrawable().apply {
                setColor(p.bgRecessed); cornerRadius = context.dpf(Tokens.RADIUS_MD)
                // plan-ui: translating gets the Bridge Teal frame (warning amber while the pack is missing)
                val stroke = when { translation.missing -> p.statusWarning; translation.on -> p.accentTranslate; else -> p.borderSubtle }
                setStroke(maxOf(1, context.dpf(if (translation.on) look.borderState else look.border).toInt()), stroke)
            }
            if (translation.missing) { isClickable = true; setOnClickListener { listener.onOpenApp() } }
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_NONE // no spoken echo into an open mic (plan-ui §7)
        }
        preview = tv
        renderPreview(tv)
        bar2.addView(tv, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.MATCH_PARENT))

        // Bar 3: HOLD CMD + mic pad (56 dp pads in a 60 dp bar)
        val bar3 = row(60f, col)
        bar3.addView(commandPad(), LinearLayout.LayoutParams(0, d(Tokens.PAD_HEIGHT.toFloat()), 1f).apply { marginEnd = d(6f) })
        bar3.addView(micPadView(), LinearLayout.LayoutParams(0, d(Tokens.PAD_HEIGHT.toFloat()), 2f))

        // Bar 4: ABC . , ? Space BS Enter
        bar4(col)
    }

    /** Unpin from docked bottom panel back to the floating mic bubble. */
    private fun unpinKey(): View = FrameLayout(context).apply {
        addView(utilKey("", "Unpin to floating bubble") { setDocked(false) }, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        addView(PinGlyph(context, look.p.textPrimary, unpin = true), LayoutParams(d(22f), d(22f), Gravity.CENTER))
    }

    /** The keycap with a drawn gear on top (the system fonts have no good gear glyph). */
    private fun gearKey(): View = FrameLayout(context).apply {
        addView(utilKey("", "Open TalkType settings") { listener.onOpenApp() }, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        addView(GearGlyph(context, look.p.textPrimary), LayoutParams(d(22f), d(22f), Gravity.CENTER))
    }

    private fun utilKey(glyph: String, desc: String, onClick: () -> Unit) =
        keyView(context, look, glyph, desc, sp = 20f).apply { setOnClickListener { onClick() } }

    private fun bar4(col: LinearLayout) {
        val bar = row(48f, col)
        fun add(v: View, w: Float) = bar.addView(v, LinearLayout.LayoutParams(0, d(48f), w).apply { marginStart = d(2f); marginEnd = d(2f) })
        add(keyView(context, look, "ABC", "Typing keyboard", strong = true).apply { setOnClickListener { listener.onLayer(Layer.QWERTY) } }, 1f)
        add(keyView(context, look, ". , ?", "Punctuation", strong = true).apply {
            setOnClickListener { listener.onChar(".") }
            setOnLongClickListener { listener.onChar(","); true } // ponytail: the thumb strip of `, ? ! ¿ ¡` is M2 polish
        }, 1f)
        add(keyView(context, look, "space", "Space").apply { setOnClickListener { listener.onChar(" ") } }, 2f)
        add(backspaceKey(), 1f)
        add(keyView(context, look, enterLabel, "Enter", sp = 18f).apply { setOnClickListener { listener.onEnter() } }, 1f)
    }

    private fun backspaceKey(): TextView = keyView(context, look, "⌫", "Backspace", sp = 20f).apply {
        val repeat = object : Runnable {
            override fun run() { listener.onBackspace(); handler.postDelayed(this, 50) }
        }
        @SuppressLint("ClickableViewAccessibility")
        val t = OnTouchListener { v, e ->
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> { v.isPressed = true; listener.onBackspace(); handler.postDelayed(repeat, 400) }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> { v.isPressed = false; handler.removeCallbacks(repeat) }
            }
            true
        }
        setOnTouchListener(t)
        setOnClickListener { } // accessibility click
    }

    private fun commandPad(): View {
        val pad = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
        }
        pad.addView(TextView(context).apply {
            text = "⚡︎ HOLD CMD"; textSize = Tokens.TYPE_BODY_SP - 1
            setTypeface(typeface, Typeface.BOLD); includeFontPadding = false; gravity = Gravity.CENTER
        })
        pad.addView(TextView(context).apply {
            gravity = Gravity.CENTER
            textSize = Tokens.TYPE_CAPTION_SP - 1
            includeFontPadding = false
        })
        commandPad = pad
        renderCommandPad(pad)
        commandTouch = CommandPadTouch(pad) { edge, atNs ->
            listener.onCommand(edge, atNs)
            if (edge != CommandEdge.DOWN && dockedLookPending) {
                post {
                    if (dockedLookPending && commandTouch?.active != true) rebuild()
                }
            }
        }
        return pad
    }

    private fun renderCommandPad(pad: LinearLayout) {
        val p = look.p
        val active = micState == MicState.COMMAND
        val outline = if (active) p.accentCommand else p.borderControl
        pad.background = keycap(context, look, if (active) p.bgActive else p.bgSurface, outline, if (active) look.borderCommand else look.border)
        pad.contentDescription = if (active) "Release or activate to run voice command" else "Hold or long-press for voice command"
        (pad.getChildAt(0) as TextView).setTextColor(if (active) p.accentCommand else p.textPrimary)
        (pad.getChildAt(1) as TextView).apply {
            text = if (active) "release to run" else "Voice Command"
            setTextColor(p.textSecondary)
        }
    }

    private fun micPadView(): View {
        val p = look.p
        val listening = micState == MicState.LISTENING
        val packMissing = translation.missing && micState == MicState.IDLE
        val warn = micState == MicState.NEEDS_PERMISSION || packMissing
        val err = micState == MicState.ERROR
        val outline = when {
            listening -> p.accentRecord
            warn -> p.statusWarning
            err -> p.statusError
            else -> p.borderControl
        }
        val fill = when {
            warn -> p.bgTintWarning
            err -> p.bgTintError
            else -> p.bgSurface
        }
        val pad = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            background = keycap(context, look, fill, outline, if (listening || warn || err) look.borderState else look.border)
            contentDescription = when (micState) {
                MicState.FINISHING -> "Finishing dictation"
                MicState.LISTENING -> "Stop dictation"
                else -> "Start dictation"
            }
            isClickable = true
            setOnClickListener { listener.onMicTap() }
        }
        val top = LinearLayout(context).apply { orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER }
        val title: String
        val sub: String
        when (micState) {
            MicState.LISTENING -> { title = "LISTENING"; sub = "Tap to Stop" }
            MicState.FINISHING -> { title = "FINISHING…"; sub = "Updating text" }
            MicState.LOADING -> { title = "LOADING…"; sub = micLabel.ifEmpty { "Warming up the model" } }
            MicState.COMMAND -> { title = "COMMAND"; sub = "Release to run" }
            MicState.NEEDS_PERMISSION -> { title = "⚠ MIC OFF"; sub = "Tap to allow microphone" }
            MicState.ERROR -> { title = "⚠ ERROR"; sub = micLabel.ifEmpty { "Tap to retry" } }
            MicState.IDLE -> if (packMissing) { title = "⚠ PACK MISSING"; sub = "Download in TalkType" }
                else { title = "Tap to Speak"; sub = if (translation.on) "EN → ${translation.target.chip} · on-device" else "On-device · private" }
        }
        val accent = if (listening) p.accentRecord else p.textPrimary
        if (listening) {
            top.addView(TextView(context).apply { text = "●"; setTextColor(p.accentRecord); textSize = 12f; includeFontPadding = false })
            val meter = VuMeter(context, p.accentRecord, p.borderSubtle).also { vu = it; it.level = level }
            top.addView(meter, LinearLayout.LayoutParams(d(54f), d(18f)).apply { marginStart = d(6f); marginEnd = d(6f) })
        } else {
            top.addView(MicGlyph(context, accent, false), LinearLayout.LayoutParams(d(16f), d(20f)).apply { marginEnd = d(6f) })
        }
        top.addView(TextView(context).apply {
            text = title; textSize = Tokens.TYPE_BODY_SP - 1; setTextColor(accent)
            setTypeface(typeface, Typeface.BOLD); includeFontPadding = false
        })
        pad.addView(top)
        pad.addView(TextView(context).apply {
            gravity = Gravity.CENTER
            text = sub; textSize = Tokens.TYPE_CAPTION_SP - 1; setTextColor(p.textSecondary); includeFontPadding = false
            maxLines = 1
        })
        micPad = pad
        return pad
    }

    private fun renderPreview(tv: TextView) {
        tv.text = formatPreviewText(look, committed, tentative, micState, langChip, translation = translation, original = original)
    }

    // ---------------------------------------------------------------- Layer 2

    private val rows = listOf("qwertyuiop", "asdfghjkl", "zxcvbnm")
    private val symRows = listOf("1234567890", "-/:;()$&@\"", "#%+=*.,?!'")

    private fun typingLayer(col: LinearLayout) {
        val p = look.p
        if (secure) {
            val bar = row(48f, col, 0f)
            bar.addView(TextView(context).apply {
                text = "\uD83D\uDD12 Password field \u2014 Microphone disabled"; textSize = Tokens.TYPE_BODY_SP - 1
                setTextColor(p.statusWarning); setTypeface(typeface, Typeface.BOLD); setPadding(d(10f), 0, d(6f), 0)
                maxLines = 2; includeFontPadding = false; gravity = Gravity.CENTER_VERTICAL
                background = GradientDrawable().apply {
                    setColor(p.bgTintWarning); cornerRadius = context.dpf(Tokens.RADIUS_MD)
                    setStroke(maxOf(1, context.dpf(look.borderState).toInt()), p.statusWarning)
                }
            }, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.MATCH_PARENT, 1f).apply { marginEnd = d(4f) })
            bar.addView(utilKey("⌨︎", "Switch keyboard") { listener.onSwitchKeyboard() }, LinearLayout.LayoutParams(d(48f), d(48f)))
        }
        val symbols = layer == Layer.SYMBOLS
        val src = if (symbols) symRows else rows
        var first = !secure
        for ((i, letters) in src.withIndex()) {
            val r = row(48f, col, if (first) 0f else 4f)
            first = false
            val inset = if (!symbols && i == 1) 0.5f else 0f
            if (inset > 0) r.addView(View(context), LinearLayout.LayoutParams(0, 1, inset))
            if (i == 2 && !symbols) r.addView(shiftKey(), LinearLayout.LayoutParams(0, d(48f), 1.5f).apply { marginEnd = d(2f); marginStart = d(2f) })
            for (ch in letters) {
                val label = if (!symbols && shift > 0) ch.uppercase() else ch.toString()
                r.addView(keyView(context, look, label, label, sp = 18f).apply { setOnClickListener { typed(label) } },
                    LinearLayout.LayoutParams(0, d(48f), 1f).apply { marginStart = d(2f); marginEnd = d(2f) })
            }
            if (inset > 0) r.addView(View(context), LinearLayout.LayoutParams(0, 1, inset))
            if (i == 2) r.addView(backspaceKey(), LinearLayout.LayoutParams(0, d(48f), 1.5f).apply { marginStart = d(2f); marginEnd = d(2f) })
        }
        // Bottom row: 123/ABC, Voice, switch keyboard, space, enter. Keys are >= 48 dp wide, space takes the rest.
        val bar = row(48f, col, 4f)
        fun fixed(v: View, w: Float = 52f) = bar.addView(v, LinearLayout.LayoutParams(d(w), d(48f)).apply { marginStart = d(2f); marginEnd = d(2f) })
        fixed(keyView(context, look, if (symbols) "ABC" else "123", if (symbols) "Letters" else "Numbers and symbols", strong = true).apply {
            setOnClickListener { listener.onLayer(if (symbols) Layer.QWERTY else Layer.SYMBOLS) }
        })
        if (!secure) fixed(keyView(context, look, "Voice", "Voice dictation", strong = true).apply { setOnClickListener { listener.onLayer(Layer.VOICE) } }, 56f)
        if (!secure) fixed(utilKey("⌨︎", "Switch keyboard") { listener.onSwitchKeyboard() })
        bar.addView(keyView(context, look, "space", "Space").apply { setOnClickListener { typed(" ") } },
            LinearLayout.LayoutParams(0, d(48f), 1f).apply { marginStart = d(2f); marginEnd = d(2f) })
        fixed(keyView(context, look, enterLabel, "Enter", sp = 18f).apply { setOnClickListener { listener.onEnter() } })
    }

    private fun shiftKey(): TextView = keyView(
        context, look, if (shift == 2) "⇪" else "⇧", "Shift", sp = 20f,
        fill = if (shift > 0) look.p.bgActive else look.p.bgSurface,
    ).apply { setOnClickListener { shift = if (shift == 0) 1 else 0; rebuild() } }

    private fun typed(s: String) {
        listener.onChar(s)
        if (shift == 1) { shift = 0; rebuild() }
    }

    private fun phoneLayer(col: LinearLayout) {
        val keys = listOf("1", "2", "3", "4", "5", "6", "7", "8", "9", "*", "0", "#")
        for (r in 0 until 4) {
            val bar = row(52f, col, if (r == 0) 0f else 4f)
            for (c in 0 until 3) {
                val k = keys[r * 3 + c]
                bar.addView(keyView(context, look, k, k, sp = 22f).apply { setOnClickListener { listener.onChar(k) } },
                    LinearLayout.LayoutParams(0, d(52f), 1f).apply { marginStart = d(2f); marginEnd = d(2f) })
            }
            val extra: View = when (r) {
                0 -> backspaceKey()
                1 -> keyView(context, look, "+", "Plus", sp = 22f).apply { setOnClickListener { listener.onChar("+") } }
                2 -> keyView(context, look, enterLabel, "Enter", sp = 18f).apply { setOnClickListener { listener.onEnter() } }
                else -> utilKey("⌨︎", "Switch keyboard") { listener.onSwitchKeyboard() }
            }
            bar.addView(extra, LinearLayout.LayoutParams(0, d(52f), 1f).apply { marginStart = d(8f); marginEnd = d(2f) })
        }
    }

    private companion object {
        val BENGALI = Regex("[ঀ-৿]")
        const val PREFS_NAME = "talktype_ime_prefs"
        const val PREF_DOCKED = "float_docked"
    }
}
