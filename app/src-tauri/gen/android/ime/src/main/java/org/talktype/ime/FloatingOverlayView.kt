package org.talktype.ime

import android.animation.Animator
import android.animation.AnimatorListenerAdapter
import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.content.SharedPreferences
import android.content.res.Configuration
import android.graphics.Canvas
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.inputmethodservice.InputMethodService
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewOutlineProvider
import android.view.animation.DecelerateInterpolator
import android.view.animation.OvershootInterpolator
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.hypot

/**
 * Full-screen transparent overlay hosting the TalkType floating voice widget:
 *  - Collapsed: 56 dp draggable edge-snapping mic bubble + optional tentative-text pill while listening.
 *  - Expanded: compact control card next to the bubble + full-screen transparent scrim to collapse on outside tap.
 *
 * Updates state (micState, VU level, tentative text) in place without tearing down views so active gestures
 * (dragging the bubble or pressing HOLD CMD) are never interrupted.
 */
class FloatingOverlayView(
    ctx: Context,
    private val prefs: SharedPreferences,
    private val listener: KeyboardView.Listener,
    private val onPin: () -> Unit,
    private val onInsetsChanged: () -> Unit,
) : FrameLayout(ctx) {

    private var look = Look("light", Tokens.light)
    private var micState = MicState.IDLE
    private var micLabel = ""
    private var langChip = "EN"
    private var enterLabel = "⏎"
    private var committed = ""
    private var tentative = ""
    private var original = ""
    private var translation = TranslationState()
    private var level = 0f

    var expanded: Boolean = false
        private set

    private val safeInsets = Rect()
    private val bubbleSizePx = ctx.dp(BUBBLE_DP)
    private val edgeMarginPx = ctx.dp(EDGE_MARGIN_DP)
    private val gapPx = ctx.dp(GAP_DP)
    private val handler = Handler(Looper.getMainLooper())

    private var bubbleX = 0
    private var bubbleY = 0
    private var positioned = false
    private var dragging = false
    private var commandTouch: CommandPadTouch? = null
    private var cardLookPending = false
    private val commandHeld: Boolean get() = commandTouch?.active == true
    private var snapAnimator: ValueAnimator? = null
    private var lastOrientation = ctx.resources.configuration.orientation

    // Child views
    private val scrim: View
    private val bubble: FloatingBubbleView
    private val pill: LinearLayout
    private val pillDot: TextView
    private val pillText: TextView
    private var card: LinearLayout? = null

    // Card dynamic view refs (updated in place on state/level/preview changes)
    private var cardLangText: TextView? = null
    private var cardPreview: TextView? = null
    private var cardCmdPad: LinearLayout? = null
    private var cardCmdTitle: TextView? = null
    private var cardCmdSub: TextView? = null
    private var cardMicPad: LinearLayout? = null
    private var cardMicDot: TextView? = null
    private var cardMicVu: VuMeter? = null
    private var cardMicGlyph: MicGlyph? = null
    private var cardMicTitle: TextView? = null
    private var cardMicSub: TextView? = null
    private var cardEnterBtn: TextView? = null

    init {
        clipChildren = false
        clipToPadding = false
        isClickable = false
        isFocusable = false

        scrim = View(ctx).apply {
            visibility = GONE
            contentDescription = "Collapse TalkType controls"
            isClickable = true
            isFocusable = false
            setOnClickListener { collapse() }
        }
        addView(scrim, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))

        pillDot = TextView(ctx).apply {
            textSize = 11f
            includeFontPadding = false
            setPadding(0, 0, ctx.dp(6f), 0)
        }
        pillText = TextView(ctx).apply {
            maxLines = 2
            textSize = Tokens.TYPE_PREVIEW_COMPACT_SP
            includeFontPadding = false
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_NONE
        }
        pill = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(ctx.dp(12f), ctx.dp(8f), ctx.dp(12f), ctx.dp(8f))
            visibility = GONE
            isClickable = false
            isFocusable = false
            outlineProvider = roundedOutline(ctx.dpf(Tokens.RADIUS_XL))
            clipToOutline = false
            addView(pillDot, LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT))
            addView(pillText, LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT))
        }
        addView(pill, LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT))

        bubble = FloatingBubbleView(ctx).apply {
            isClickable = true
            isFocusable = false
            outlineProvider = object : ViewOutlineProvider() {
                override fun getOutline(view: View, outline: Outline) {
                    outline.setOval(0, 0, view.width, view.height)
                }
            }
            setOnClickListener {
                if (expanded) collapse() else expand()
            }
        }
        attachDragHandler(bubble)
        addView(bubble, LayoutParams(bubbleSizePx, bubbleSizePx))

        rebuildCard()
        applyLookToAll()
        syncDynamicState()
    }

    // ------------------------------------------------------------------ public API

    fun setLook(l: Look) {
        look = l
        if (commandHeld) {
            cardLookPending = true
        } else if (!dragging) {
            rebuildCard()
        }
        applyLookToAll()
        syncDynamicState()
        repositionAll()
    }

    fun setMicState(s: MicState, label: String = "") {
        micState = s
        micLabel = label
        syncDynamicState()
        updatePillVisibilityAndPosition()
    }

    fun setLevel(v: Float) {
        level = v.coerceIn(0f, 1f)
        bubble.level = level
        cardMicVu?.level = level
    }

    fun setPreview(committedText: String, tentativeText: String) {
        committed = committedText
        tentative = tentativeText
        renderPreviewViews()
        updatePillVisibilityAndPosition()
    }

    /** Translation on/off, target and downloaded packs (the card's switch row, the preview, a teal bubble ring). */
    fun setTranslation(state: TranslationState, originalText: String) {
        val rowChanged = translation.on != state.on || translation.target != state.target || translation.missing != state.missing
        translation = state
        original = originalText
        bubble.translating = state.on
        if (rowChanged && !commandHeld && !dragging) rebuildCard()
        renderPreviewViews()
        updatePillVisibilityAndPosition()
    }

    fun setMeta(lang: String, enter: String) {
        langChip = lang
        enterLabel = enter
        cardLangText?.text = "  $langChip ▾"
        cardEnterBtn?.text = enterLabel
        renderPreviewViews()
    }

    fun setSafeInsets(insets: Rect) {
        if (safeInsets == insets) return
        safeInsets.set(insets)
        if (width > 0 && height > 0) {
            restoreSavedPosition()
            repositionAll()
            onInsetsChanged()
        }
    }

    fun onOrientationChanged(newOrientation: Int) {
        if (newOrientation == lastOrientation) return
        lastOrientation = newOrientation
        snapAnimator?.cancel()
        collapse(immediate = true)
        positioned = false
        requestLayout()
    }

    fun expand() {
        if (expanded) return
        expanded = true
        scrim.visibility = VISIBLE
        pill.visibility = GONE
        val c = card ?: return
        c.animate().cancel()
        c.visibility = VISIBLE
        positionCard()
        if (context.isReducedMotion()) {
            c.alpha = 1f
            c.scaleX = 1f
            c.scaleY = 1f
        } else {
            c.alpha = 0f
            c.scaleX = 0.94f
            c.scaleY = 0.94f
            c.animate()
                .alpha(1f)
                .scaleX(1f)
                .scaleY(1f)
                .setDuration(140L)
                .setInterpolator(DecelerateInterpolator())
                .setListener(null)
                .start()
        }
        updateBubbleA11y()
        onInsetsChanged()
    }

    fun collapse(immediate: Boolean = false) {
        if (!expanded) return
        expanded = false
        commandTouch?.cancel()
        scrim.visibility = GONE
        val c = card
        if (c != null) {
            c.animate().cancel()
            if (immediate || context.isReducedMotion()) {
                c.visibility = GONE
                c.alpha = 1f
                c.scaleX = 1f
                c.scaleY = 1f
            } else {
                c.animate()
                    .alpha(0f)
                    .scaleX(0.96f)
                    .scaleY(0.96f)
                    .setDuration(100L)
                    .setListener(object : AnimatorListenerAdapter() {
                        override fun onAnimationEnd(animation: Animator) {
                            if (!expanded) {
                                c.visibility = GONE
                                c.alpha = 1f
                                c.scaleX = 1f
                                c.scaleY = 1f
                            }
                        }
                    })
                    .start()
            }
        }
        updateBubbleA11y()
        updatePillVisibilityAndPosition()
        onInsetsChanged()
    }

    /**
     * Report zero content/visible insets so the host app never shifts, and restrict the touchable region:
     *  - Collapsed: strictly the 56 dp bubble (taps outside reach the app).
     *  - Expanded: full window (taps outside card/bubble hit the scrim and collapse).
     */
    fun fillInsets(outInsets: InputMethodService.Insets, decorView: View?) {
        val decorH = decorView?.height?.takeIf { it > 0 } ?: height
        val decorW = decorView?.width?.takeIf { it > 0 } ?: width
        outInsets.contentTopInsets = decorH
        outInsets.visibleTopInsets = decorH
        outInsets.touchableInsets = InputMethodService.Insets.TOUCHABLE_INSETS_REGION
        if (expanded) {
            outInsets.touchableRegion.set(0, 0, decorW, decorH)
            return
        }
        val loc = IntArray(2)
        if (bubble.width > 0 && bubble.height > 0) {
            bubble.getLocationInWindow(loc)
            outInsets.touchableRegion.set(loc[0], loc[1], loc[0] + bubble.width, loc[1] + bubble.height)
        } else if (width > 0 && height > 0) {
            getLocationInWindow(loc)
            val p = if (positioned) PointI(bubbleX, bubbleY) else computeSavedPosition()
            outInsets.touchableRegion.set(
                loc[0] + p.x,
                loc[1] + p.y,
                loc[0] + p.x + bubbleSizePx,
                loc[1] + p.y + bubbleSizePx,
            )
        } else {
            outInsets.touchableRegion.setEmpty()
        }
    }

    // ------------------------------------------------------------------ layout & positioning

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        if (w <= 0 || h <= 0) return
        if (!positioned || w != oldw || h != oldh) {
            restoreSavedPosition()
            repositionAll()
            post { onInsetsChanged() }
        }
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        super.onLayout(changed, left, top, right, bottom)
        if (width <= 0 || height <= 0) return
        if (!positioned) {
            restoreSavedPosition()
        }
        applyBubbleTranslation()
        if (expanded) positionCard()
        if (pill.visibility == VISIBLE) positionPill()
    }

    private fun safeBounds(): SafeBounds {
        val screenLoc = IntArray(2)
        getLocationOnScreen(screenLoc)
        val statusBarFallback = if (screenLoc[1] == 0) statusBarHeightPx() else 0
        val topSafe = maxOf(safeInsets.top, statusBarFallback)
        return SafeBounds(
            left = safeInsets.left,
            top = topSafe,
            right = maxOf(safeInsets.left + bubbleSizePx + edgeMarginPx * 2, width - safeInsets.right),
            bottom = maxOf(topSafe + bubbleSizePx + edgeMarginPx * 2, height - safeInsets.bottom),
        )
    }

    private fun statusBarHeightPx(): Int {
        val id = resources.getIdentifier("status_bar_height", "dimen", "android")
        return if (id > 0) resources.getDimensionPixelSize(id) else context.dp(24f)
    }

    private fun orientationKey(): String =
        if (resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE) "landscape" else "portrait"

    private fun loadSavedPos(): BubblePos {
        val k = orientationKey()
        val sideStr = prefs.getString("float_side_$k", null)
        val side = if (sideStr == "left") EdgeSide.LEFT else EdgeSide.RIGHT
        val yFrac = prefs.getFloat("float_y_$k", BubblePos.DEFAULT_Y_FRAC)
        return BubblePos(side, yFrac)
    }

    private fun savePos(pos: BubblePos) {
        val k = orientationKey()
        prefs.edit()
            .putString("float_side_$k", if (pos.side == EdgeSide.LEFT) "left" else "right")
            .putFloat("float_y_$k", pos.yFrac)
            .apply()
    }

    private fun computeSavedPosition(): PointI =
        FloatingGeometry.positionFromSaved(loadSavedPos(), bubbleSizePx, safeBounds(), edgeMarginPx)

    private fun restoreSavedPosition() {
        val p = computeSavedPosition()
        bubbleX = p.x
        bubbleY = p.y
        positioned = true
    }

    private fun applyBubbleTranslation() {
        bubble.translationX = bubbleX.toFloat()
        bubble.translationY = bubbleY.toFloat()
    }

    private fun bubbleRect(): RectI = RectI(bubbleX, bubbleY, bubbleX + bubbleSizePx, bubbleY + bubbleSizePx)

    private fun repositionAll() {
        if (width <= 0 || height <= 0) return
        applyBubbleTranslation()
        if (expanded) positionCard()
        updatePillVisibilityAndPosition()
    }

    private fun desiredCardWidthPx(): Int {
        val safe = safeBounds()
        val besideAvail = safe.width - bubbleSizePx - edgeMarginPx * 2 - gapPx
        val maxCard = context.dp(292f)
        val minCard = context.dp(264f)
        return if (besideAvail >= minCard) {
            minOf(maxCard, besideAvail)
        } else {
            minOf(maxCard, maxOf(minCard, safe.width - edgeMarginPx * 2))
        }
    }

    private fun positionCard() {
        if (commandHeld) return
        val c = card ?: return
        if (width <= 0 || height <= 0) return
        val cardW = desiredCardWidthPx()
        val lp = c.layoutParams
        if (lp.width != cardW) {
            lp.width = cardW
            c.layoutParams = lp
        }
        c.measure(
            MeasureSpec.makeMeasureSpec(cardW, MeasureSpec.EXACTLY),
            MeasureSpec.makeMeasureSpec(height, MeasureSpec.AT_MOST),
        )
        val pos = FloatingGeometry.placeCard(bubbleRect(), c.measuredWidth, c.measuredHeight, safeBounds(), edgeMarginPx, gapPx)
        c.translationX = pos.x.toFloat()
        c.translationY = pos.y.toFloat()
        val onRight = bubbleRect().centerX >= safeBounds().midX
        c.pivotX = if (onRight) c.measuredWidth.toFloat() else 0f
        c.pivotY = (bubbleRect().centerY - pos.y).coerceIn(0, c.measuredHeight).toFloat()
    }

    private fun shouldShowPill(): Boolean =
        !expanded && (translation.missing || micState == MicState.LISTENING || micState == MicState.COMMAND || micState == MicState.LOADING || micState == MicState.FINISHING || tentative.isNotEmpty())

    private fun updatePillVisibilityAndPosition() {
        if (!shouldShowPill()) {
            pill.visibility = GONE
            return
        }
        pill.visibility = VISIBLE
        positionPill()
    }

    private fun positionPill() {
        if (width <= 0 || height <= 0) return
        val safe = safeBounds()
        val maxPillW = minOf(context.dp(236f), maxOf(context.dp(120f), safe.width - bubbleSizePx - edgeMarginPx * 2 - gapPx))
        pillText.maxWidth = maxOf(context.dp(80f), maxPillW - context.dp(36f))
        pill.measure(
            MeasureSpec.makeMeasureSpec(maxPillW, MeasureSpec.AT_MOST),
            MeasureSpec.makeMeasureSpec(height, MeasureSpec.AT_MOST),
        )
        val pos = FloatingGeometry.placePill(bubbleRect(), pill.measuredWidth, pill.measuredHeight, safe, edgeMarginPx, gapPx)
        pill.translationX = pos.x.toFloat()
        pill.translationY = pos.y.toFloat()
    }

    // ------------------------------------------------------------------ dragging & edge snap

    @SuppressLint("ClickableViewAccessibility")
    private fun attachDragHandler(target: View) {
        val touchSlop = ViewConfiguration.get(context).scaledTouchSlop
        var downRawX = 0f
        var downRawY = 0f
        var startX = 0
        var startY = 0

        target.setOnTouchListener { v, e ->
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    snapAnimator?.cancel()
                    v.parent?.requestDisallowInterceptTouchEvent(true)
                    downRawX = e.rawX
                    downRawY = e.rawY
                    startX = bubbleX
                    startY = bubbleY
                    dragging = false
                    v.isPressed = true
                    true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = e.rawX - downRawX
                    val dy = e.rawY - downRawY
                    if (!dragging && hypot(dx.toDouble(), dy.toDouble()) > touchSlop) {
                        dragging = true
                        v.isPressed = false
                        if (expanded) collapse(immediate = true)
                    }
                    if (dragging) {
                        val clamped = FloatingGeometry.clampBubble(
                            startX + dx.toInt(),
                            startY + dy.toInt(),
                            bubbleSizePx,
                            safeBounds(),
                            edgeMarginPx,
                        )
                        bubbleX = clamped.x
                        bubbleY = clamped.y
                        applyBubbleTranslation()
                        if (pill.visibility == VISIBLE) positionPill()
                    }
                    true
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    v.isPressed = false
                    if (dragging) {
                        dragging = false
                        val (snapped, saved) = FloatingGeometry.snapToEdge(
                            bubbleX,
                            bubbleY,
                            bubbleSizePx,
                            safeBounds(),
                            edgeMarginPx,
                        )
                        savePos(saved)
                        animateSnapTo(snapped)
                    } else if (e.actionMasked == MotionEvent.ACTION_UP) {
                        v.performClick()
                    }
                    true
                }
                else -> false
            }
        }
    }

    private fun animateSnapTo(target: PointI) {
        snapAnimator?.cancel()
        val fromX = bubbleX
        bubbleY = target.y
        if (context.isReducedMotion() || fromX == target.x) {
            bubbleX = target.x
            applyBubbleTranslation()
            if (pill.visibility == VISIBLE) positionPill()
            onInsetsChanged()
            return
        }
        snapAnimator = ValueAnimator.ofInt(fromX, target.x).apply {
            duration = 200L
            interpolator = OvershootInterpolator(0.75f)
            addUpdateListener { anim ->
                bubbleX = anim.animatedValue as Int
                applyBubbleTranslation()
                if (pill.visibility == VISIBLE) positionPill()
            }
            addListener(object : AnimatorListenerAdapter() {
                override fun onAnimationEnd(animation: Animator) {
                    bubbleX = target.x
                    applyBubbleTranslation()
                    if (pill.visibility == VISIBLE) positionPill()
                    onInsetsChanged()
                }
            })
            start()
        }
    }

    // ------------------------------------------------------------------ expanded card

    private fun d(v: Float) = context.dp(v)

    private fun rebuildCard() {
        cardLookPending = false
        val wasVisible = expanded
        card?.let { removeView(it) }
        val p = look.p

        val root = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(d(8f), d(8f), d(8f), d(8f))
            background = GradientDrawable().apply {
                setColor(p.bgCanvas)
                cornerRadius = context.dpf(Tokens.RADIUS_LG)
                setStroke(maxOf(1, context.dpf(look.border).toInt()), p.borderControl)
            }
            outlineProvider = roundedOutline(context.dpf(Tokens.RADIUS_LG))
            elevation = if (look.hc) 0f else context.dpf(8f)
            visibility = if (wasVisible) VISIBLE else GONE
            isClickable = true // consume taps on card background so they don't hit the collapse scrim
            isFocusable = false
        }

        // Row 1 (48 dp): language chip, spacer, Pin to bottom, Settings, Switch keyboard
        val row1 = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val langTv = TextView(context).apply {
            text = "  $langChip ▾"
            textSize = Tokens.TYPE_BADGE_MONO_SP + 2
            setTypeface(Typeface.MONOSPACE, Typeface.BOLD)
            setTextColor(p.textPrimary)
            includeFontPadding = false
        }
        cardLangText = langTv
        val langChipView = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            minimumWidth = d(64f)
            setPadding(d(8f), 0, d(8f), 0)
            background = keycap(context, look, p.bgSurface, p.borderControl, look.border)
            contentDescription = "Language $langChip. Opens TalkType settings"
            isClickable = true
            isFocusable = false
            setOnClickListener { listener.onOpenApp() }
            addView(MicGlyph(context, p.textPrimary, false), LinearLayout.LayoutParams(d(16f), d(18f)))
            addView(langTv)
        }
        row1.addView(langChipView, LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, d(48f)).apply { marginEnd = d(4f) })
        row1.addView(View(context), LinearLayout.LayoutParams(0, 1, 1f))

        // Pin to bottom button (>= 48x48 dp)
        val pinBtn = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            minimumWidth = d(56f)
            setPadding(d(8f), 0, d(8f), 0)
            background = keycap(context, look, p.bgSurface, p.borderControl, look.border)
            contentDescription = "Pin keyboard to bottom"
            isClickable = true
            isFocusable = false
            setOnClickListener {
                collapse(immediate = true)
                onPin()
            }
            addView(PinGlyph(context, p.textPrimary, unpin = false), LinearLayout.LayoutParams(d(18f), d(18f)).apply { marginEnd = d(4f) })
            addView(TextView(context).apply {
                text = "Pin"
                textSize = Tokens.TYPE_CAPTION_SP + 1
                setTextColor(p.textPrimary)
                setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL), Typeface.NORMAL)
                includeFontPadding = false
            })
        }
        row1.addView(pinBtn, LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, d(48f)).apply { marginEnd = d(4f) })

        // Settings gear (48x48 dp)
        val gearBtn = FrameLayout(context).apply {
            addView(
                keyView(context, look, "", "Open TalkType settings", sp = 20f).apply {
                    setOnClickListener { listener.onOpenApp() }
                },
                LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT),
            )
            addView(GearGlyph(context, p.textPrimary), LayoutParams(d(20f), d(20f), Gravity.CENTER))
        }
        row1.addView(gearBtn, LinearLayout.LayoutParams(d(48f), d(48f)).apply { marginEnd = d(4f) })

        // Switch keyboard (48x48 dp)
        val switchBtn = keyView(context, look, "⌨︎", "Switch keyboard", sp = 20f).apply {
            setOnClickListener { listener.onSwitchKeyboard() }
        }
        row1.addView(switchBtn, LinearLayout.LayoutParams(d(48f), d(48f)))
        root.addView(row1, LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, d(48f)))

        // Translation row (48 dp): the switch and the target chip
        root.addView(
            translateBar(context, look, translation, { listener.onTranslateToggle() }, { listener.onTranslateTarget(it) }),
            LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, d(48f)).apply { topMargin = d(6f) },
        )

        // Compact live preview strip inside card (shown when active or text present)
        val prev = TextView(context).apply {
            maxLines = 2
            gravity = Gravity.CENTER_VERTICAL
            setPadding(d(8f), d(4f), d(8f), d(4f))
            textSize = Tokens.TYPE_PREVIEW_COMPACT_SP
            background = GradientDrawable().apply {
                setColor(p.bgRecessed)
                cornerRadius = context.dpf(Tokens.RADIUS_MD)
                val stroke = when { translation.missing -> p.statusWarning; translation.on -> p.accentTranslate; else -> p.borderSubtle }
                setStroke(maxOf(1, context.dpf(if (translation.on) look.borderState else look.border).toInt()), stroke)
            }
            if (translation.missing) { isClickable = true; setOnClickListener { listener.onOpenApp() } }
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_NONE
            visibility = GONE
        }
        cardPreview = prev
        root.addView(prev, LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT).apply { topMargin = d(6f) })

        // Row 2 (56 dp): HOLD CMD + Mic start/stop
        val row2 = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val cmdTitle = TextView(context).apply {
            text = "⚡︎ HOLD"
            textSize = Tokens.TYPE_CAPTION_SP + 1
            setTypeface(typeface, Typeface.BOLD)
            includeFontPadding = false
            gravity = Gravity.CENTER
        }
        val cmdSub = TextView(context).apply {
            text = "CMD"
            textSize = Tokens.TYPE_CAPTION_SP - 1
            includeFontPadding = false
            gravity = Gravity.CENTER
        }
        val cmdPad = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            addView(cmdTitle)
            addView(cmdSub)
        }
        commandTouch = CommandPadTouch(cmdPad) { edge, atNs ->
            listener.onCommand(edge, atNs)
            if (edge != CommandEdge.DOWN) {
                post {
                    if (!commandHeld) {
                        if (cardLookPending) setLook(look) else renderPreviewViews()
                    }
                }
            }
        }
        cardCmdPad = cmdPad
        cardCmdTitle = cmdTitle
        cardCmdSub = cmdSub
        row2.addView(cmdPad, LinearLayout.LayoutParams(0, d(Tokens.PAD_HEIGHT.toFloat()), 1f).apply { marginEnd = d(6f) })

        val micDot = TextView(context).apply {
            text = "●"
            textSize = 11f
            includeFontPadding = false
            visibility = GONE
        }
        val micVu = VuMeter(context, p.accentRecord, p.borderSubtle).apply {
            visibility = GONE
        }
        val micGlyph = MicGlyph(context, p.textPrimary, false)
        val micTitle = TextView(context).apply {
            textSize = Tokens.TYPE_BODY_SP - 1
            setTypeface(typeface, Typeface.BOLD)
            includeFontPadding = false
        }
        val micSub = TextView(context).apply {
            textSize = Tokens.TYPE_CAPTION_SP - 1
            includeFontPadding = false
            maxLines = 1
            gravity = Gravity.CENTER
        }
        val micTop = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            addView(micDot, LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT).apply { marginEnd = d(4f) })
            addView(micVu, LinearLayout.LayoutParams(d(42f), d(16f)).apply { marginEnd = d(6f) })
            addView(micGlyph, LinearLayout.LayoutParams(d(16f), d(18f)).apply { marginEnd = d(6f) })
            addView(micTitle, LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT))
        }
        val micPad = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            isClickable = true
            isFocusable = false
            setOnClickListener { listener.onMicTap() }
            addView(micTop)
            addView(micSub)
        }
        cardMicPad = micPad
        cardMicDot = micDot
        cardMicVu = micVu
        cardMicGlyph = micGlyph
        cardMicTitle = micTitle
        cardMicSub = micSub
        row2.addView(micPad, LinearLayout.LayoutParams(0, d(Tokens.PAD_HEIGHT.toFloat()), 1.55f))
        root.addView(row2, LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, d(Tokens.PAD_HEIGHT.toFloat())).apply { topMargin = d(6f) })

        // Row 3 (48 dp): ABC (opens docked typing layer), Backspace (repeat), Enter
        val row3 = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val abcBtn = keyView(context, look, "ABC", "Typing keyboard", strong = true).apply {
            setOnClickListener {
                collapse(immediate = true)
                listener.onLayer(Layer.QWERTY)
            }
        }
        val bsBtn = keyView(context, look, "⌫", "Backspace", sp = 20f).apply {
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
            setOnClickListener { }
        }
        val enterBtn = keyView(context, look, enterLabel, "Enter", sp = 18f).apply {
            setOnClickListener { listener.onEnter() }
        }
        cardEnterBtn = enterBtn

        row3.addView(abcBtn, LinearLayout.LayoutParams(0, d(48f), 1f).apply { marginEnd = d(4f) })
        row3.addView(bsBtn, LinearLayout.LayoutParams(0, d(48f), 1f).apply { marginEnd = d(4f) })
        row3.addView(enterBtn, LinearLayout.LayoutParams(0, d(48f), 1f))
        root.addView(row3, LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, d(48f)).apply { topMargin = d(6f) })

        card = root
        // Insert card right above scrim, below bubble so bubble remains crisp alongside it.
        addView(root, 1, LayoutParams(d(280f), LayoutParams.WRAP_CONTENT))
    }

    // ------------------------------------------------------------------ state synchronization

    private fun applyLookToAll() {
        bubble.look = look
        bubble.elevation = if (look.hc) 0f else context.dpf(6f)
        pill.elevation = if (look.hc) 0f else context.dpf(4f)
        updatePillStyle()
    }

    private fun updatePillStyle() {
        val p = look.p
        val strokeColor = when (micState) {
            MicState.LISTENING -> p.accentRecord
            MicState.COMMAND -> p.accentCommand
            MicState.LOADING, MicState.FINISHING, MicState.NEEDS_PERMISSION -> p.statusWarning
            MicState.ERROR -> p.statusError
            MicState.IDLE -> p.borderControl
        }
        val strokeDp = when (micState) {
            MicState.COMMAND -> look.borderCommand
            MicState.IDLE -> look.border
            else -> look.borderState
        }
        pill.background = GradientDrawable().apply {
            setColor(p.bgSurface)
            cornerRadius = context.dpf(Tokens.RADIUS_XL)
            setStroke(maxOf(1, context.dpf(strokeDp).toInt()), strokeColor)
        }
        when (micState) {
            MicState.COMMAND -> { pillDot.text = "⚡︎"; pillDot.setTextColor(p.accentCommand); pillDot.visibility = VISIBLE }
            MicState.LOADING, MicState.FINISHING -> { pillDot.text = "◐"; pillDot.setTextColor(p.statusWarning); pillDot.visibility = VISIBLE }
            MicState.LISTENING -> { pillDot.text = "●"; pillDot.setTextColor(p.accentRecord); pillDot.visibility = VISIBLE }
            else -> { pillDot.visibility = GONE }
        }
    }

    private fun syncDynamicState() {
        val p = look.p
        bubble.micState = micState
        bubble.level = level
        updateBubbleA11y()
        updatePillStyle()

        // Update HOLD CMD pad in place (never destroys touch gesture)
        val cmdActive = micState == MicState.COMMAND
        val cmdOutline = if (cmdActive) p.accentCommand else p.borderControl
        cardCmdPad?.contentDescription =
            if (cmdActive) "Release or activate to run voice command" else "Hold or long-press for voice command"
        cardCmdPad?.background = keycap(
            context,
            look,
            if (cmdActive) p.bgActive else p.bgSurface,
            cmdOutline,
            if (cmdActive) look.borderCommand else look.border,
        )
        cardCmdPad?.refreshDrawableState()
        cardCmdTitle?.setTextColor(if (cmdActive) p.accentCommand else p.textPrimary)
        cardCmdSub?.text = if (cmdActive) "release" else "CMD"
        cardCmdSub?.setTextColor(p.textSecondary)

        // Update Mic pad in place
        val listening = micState == MicState.LISTENING
        val warn = micState == MicState.NEEDS_PERMISSION || micState == MicState.LOADING
        val err = micState == MicState.ERROR
        val micOutline = when {
            listening -> p.accentRecord
            micState == MicState.COMMAND -> p.accentCommand
            warn -> p.statusWarning
            err -> p.statusError
            else -> p.borderControl
        }
        val micFill = when {
            micState == MicState.NEEDS_PERMISSION -> p.bgTintWarning
            err -> p.bgTintError
            else -> p.bgSurface
        }
        cardMicPad?.background = keycap(
            context,
            look,
            micFill,
            micOutline,
            if (listening || warn || err || micState == MicState.COMMAND) look.borderState else look.border,
        )
        cardMicPad?.contentDescription = when (micState) {
            MicState.FINISHING -> "Finishing dictation"
            MicState.LISTENING -> "Stop dictation"
            else -> "Start dictation"
        }

        val title: String
        val sub: String
        when (micState) {
            MicState.LISTENING -> { title = "Stop"; sub = "Listening" }
            MicState.FINISHING -> { title = "Finishing…"; sub = "Updating text" }
            MicState.LOADING -> { title = "Loading…"; sub = micLabel.ifEmpty { "Warming up" } }
            MicState.COMMAND -> { title = "Command"; sub = "Release to run" }
            MicState.NEEDS_PERMISSION -> { title = "Allow mic"; sub = "Permission needed" }
            MicState.ERROR -> { title = "Error"; sub = micLabel.ifEmpty { "Tap to retry" } }
            MicState.IDLE -> { title = "Speak"; sub = "Tap to start" }
        }
        val accent = when {
            listening -> p.accentRecord
            micState == MicState.COMMAND -> p.accentCommand
            else -> p.textPrimary
        }
        cardMicDot?.setTextColor(p.accentRecord)
        cardMicDot?.visibility = if (listening) VISIBLE else GONE
        cardMicVu?.apply {
            on = p.accentRecord
            off = p.borderSubtle
            this.level = this@FloatingOverlayView.level
            visibility = if (listening) VISIBLE else GONE
        }
        cardMicGlyph?.apply {
            color = accent
            filled = false
            visibility = if (listening) GONE else VISIBLE
            invalidate()
        }
        cardMicTitle?.text = title
        cardMicTitle?.setTextColor(accent)
        cardMicSub?.text = sub
        cardMicSub?.setTextColor(p.textSecondary)

        renderPreviewViews()
    }

    private fun renderPreviewViews() {
        val text = formatPreviewText(look, committed, tentative, micState, langChip, maxChars = 72, translation = translation, original = original)
        val bengali = BENGALI.containsMatchIn(committed + tentative + original)
        val lhDp = if (bengali) 22f else 20f
        applyLineHeight(pillText, lhDp)
        pillText.text = text

        // Adding a preview row would move the command pad under the finger.
        if (commandHeld) return
        cardPreview?.let { tv ->
            val showCardPreview = micState != MicState.IDLE || committed.isNotEmpty() || tentative.isNotEmpty() || translation.on
            tv.visibility = if (showCardPreview) VISIBLE else GONE
            if (showCardPreview) {
                applyLineHeight(tv, lhDp)
                tv.text = text
            }
            if (expanded) positionCard()
        }
    }

    private fun applyLineHeight(tv: TextView, lhDp: Float) {
        val fm = tv.paint.fontMetricsInt
        tv.setLineSpacing(maxOf(0f, context.dpf(lhDp) - (fm.descent - fm.ascent + fm.leading)), 1f)
    }

    private fun updateBubbleA11y() {
        val stateDesc = when (micState) {
            MicState.IDLE -> "idle"
            MicState.LISTENING -> "listening"
            MicState.COMMAND -> "command active"
            MicState.LOADING -> "loading model"
            MicState.FINISHING -> "finishing dictation"
            MicState.NEEDS_PERMISSION -> "microphone permission needed"
            MicState.ERROR -> "error"
        }
        val actionDesc = if (expanded) "Tap to collapse controls" else "Tap to open controls, drag to move"
        bubble.contentDescription = "TalkType voice keyboard, $stateDesc. $actionDesc"
    }

    private fun roundedOutline(radiusPx: Float) = object : ViewOutlineProvider() {
        override fun getOutline(view: View, outline: Outline) {
            outline.setRoundRect(0, 0, view.width, view.height, radiusPx)
        }
    }

    companion object {
        const val BUBBLE_DP = 56f
        const val EDGE_MARGIN_DP = 8f
        const val GAP_DP = 8f
        private val BENGALI = Regex("[ঀ-৿]")
    }
}

/**
 * 56 dp round floating mic bubble with Tactile Studio styling and a 9-bar segmented VU ring when listening.
 */
class FloatingBubbleView(ctx: Context) : View(ctx) {
    var look: Look = Look("light", Tokens.light)
        set(v) { field = v; invalidate() }
    var micState: MicState = MicState.IDLE
        set(v) { field = v; invalidate() }
    var level: Float = 0f
        set(v) { field = v.coerceIn(0f, 1f); invalidate() }
    /** Translating: the idle ring is Bridge Teal. */
    var translating: Boolean = false
        set(v) { field = v; invalidate() }

    private val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }
    private val strokePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    private val arcRect = RectF()
    private val glyphRect = RectF()
    private val boltPath = Path()

    override fun drawableStateChanged() {
        super.drawableStateChanged()
        invalidate()
    }

    override fun onDraw(c: Canvas) {
        val p = look.p
        val cx = width / 2f
        val cy = height / 2f
        val radius = minOf(width, height) / 2f
        if (radius <= 0f) return

        val borderDp = when (micState) {
            MicState.COMMAND -> look.borderCommand
            MicState.IDLE -> if (translating) look.borderState else look.border
            else -> look.borderState
        }
        val borderPx = maxOf(1f, context.dpf(borderDp))

        val fillColor = when {
            isPressed -> p.bgActive
            micState == MicState.COMMAND -> p.bgActive
            micState == MicState.NEEDS_PERMISSION || micState == MicState.LOADING -> p.bgTintWarning
            micState == MicState.ERROR -> p.bgTintError
            else -> p.bgSurface
        }
        val borderColor = when (micState) {
            MicState.LISTENING -> p.accentRecord
            MicState.COMMAND -> p.accentCommand
            MicState.LOADING, MicState.FINISHING, MicState.NEEDS_PERMISSION -> p.statusWarning
            MicState.ERROR -> p.statusError
            MicState.IDLE -> if (translating) p.accentTranslate else p.borderControl
        }

        // Matte circle fill
        fillPaint.color = fillColor
        c.drawCircle(cx, cy, radius - borderPx * 0.5f, fillPaint)

        // Subtle tactile bottom bevel arc in non-HC idle
        if (!look.hc && micState == MicState.IDLE && !isPressed) {
            strokePaint.color = p.bevelKeycap
            strokePaint.strokeWidth = context.dpf(2f)
            val bevelInset = borderPx + context.dpf(1f)
            arcRect.set(cx - radius + bevelInset, cy - radius + bevelInset, cx + radius - bevelInset, cy + radius - bevelInset)
            c.drawArc(arcRect, 20f, 140f, false, strokePaint)
        }

        // Crisp perimeter border
        strokePaint.color = borderColor
        strokePaint.strokeWidth = borderPx
        c.drawCircle(cx, cy, radius - borderPx * 0.5f, strokePaint)

        // 9-bar segmented VU ring when listening
        if (micState == MicState.LISTENING) {
            val ringInset = borderPx + context.dpf(3.2f)
            arcRect.set(cx - radius + ringInset, cy - radius + ringInset, cx + radius - ringInset, cy + radius - ringInset)
            strokePaint.strokeWidth = context.dpf(2.6f)
            val total = 9
            val litCount = FloatingGeometry.activeVuSegments(level, context.isReducedMotion(), total)
            val step = 360f / total
            val sweep = step - 11f
            for (i in 0 until total) {
                strokePaint.color = if (i < litCount) p.accentRecord else p.borderSubtle
                c.drawArc(arcRect, -90f + i * step + 5.5f, sweep, false, strokePaint)
            }
        }

        // Center state glyph
        when (micState) {
            MicState.COMMAND -> drawBolt(c, cx, cy, radius * 0.44f, p.accentCommand)
            MicState.LISTENING -> {
                drawMic(c, cx, cy, radius * 0.40f, p.accentRecord, filled = true)
                // Live recording indicator dot (upper-right inside ring)
                fillPaint.color = p.accentRecord
                c.drawCircle(cx + radius * 0.34f, cy - radius * 0.34f, context.dpf(3.2f), fillPaint)
            }
            MicState.LOADING, MicState.FINISHING -> {
                drawMic(c, cx, cy, radius * 0.42f, p.statusWarning, filled = false)
                // Amber loading indicator arc
                val inset = borderPx + context.dpf(3.2f)
                arcRect.set(cx - radius + inset, cy - radius + inset, cx + radius - inset, cy + radius - inset)
                strokePaint.color = p.statusWarning
                strokePaint.strokeWidth = context.dpf(2.4f)
                c.drawArc(arcRect, -90f, 120f, false, strokePaint)
            }
            MicState.NEEDS_PERMISSION -> {
                drawMic(c, cx, cy, radius * 0.42f, p.statusWarning, filled = false)
                // Diagonal muted slash + warning dot
                strokePaint.color = p.statusWarning
                strokePaint.strokeWidth = context.dpf(1.8f)
                c.drawLine(cx - radius * 0.36f, cy + radius * 0.36f, cx + radius * 0.36f, cy - radius * 0.36f, strokePaint)
            }
            MicState.ERROR -> {
                drawMic(c, cx, cy, radius * 0.42f, p.statusError, filled = false)
                fillPaint.color = p.statusError
                c.drawCircle(cx + radius * 0.36f, cy - radius * 0.36f, context.dpf(4f), fillPaint)
            }
            MicState.IDLE -> {
                drawMic(c, cx, cy, radius * 0.44f, p.textPrimary, filled = false)
            }
        }
    }

    private fun drawMic(c: Canvas, cx: Float, cy: Float, half: Float, color: Int, filled: Boolean) {
        val left = cx - half
        val top = cy - half
        val w = half * 2f
        val h = half * 2f
        val s = context.dpf(1.8f)

        glyphRect.set(left + w * 0.32f, top + h * 0.04f, left + w * 0.68f, top + h * 0.58f)
        if (filled) {
            fillPaint.color = color
            c.drawRoundRect(glyphRect, w * 0.18f, w * 0.18f, fillPaint)
        } else {
            strokePaint.color = color
            strokePaint.strokeWidth = s
            c.drawRoundRect(glyphRect, w * 0.18f, w * 0.18f, strokePaint)
        }

        strokePaint.color = color
        strokePaint.strokeWidth = s
        glyphRect.set(left + w * 0.16f, top + h * 0.22f, left + w * 0.84f, top + h * 0.78f)
        c.drawArc(glyphRect, 0f, 180f, false, strokePaint)
        c.drawLine(cx, top + h * 0.78f, cx, top + h * 0.96f, strokePaint)
        c.drawLine(left + w * 0.32f, top + h * 0.96f, left + w * 0.68f, top + h * 0.96f, strokePaint)
    }

    private fun drawBolt(c: Canvas, cx: Float, cy: Float, half: Float, color: Int) {
        boltPath.reset()
        boltPath.moveTo(cx + half * 0.12f, cy - half * 0.95f)
        boltPath.lineTo(cx - half * 0.62f, cy + half * 0.10f)
        boltPath.lineTo(cx - half * 0.04f, cy + half * 0.10f)
        boltPath.lineTo(cx - half * 0.18f, cy + half * 0.95f)
        boltPath.lineTo(cx + half * 0.62f, cy - half * 0.12f)
        boltPath.lineTo(cx + half * 0.04f, cy - half * 0.12f)
        boltPath.close()
        fillPaint.color = color
        c.drawPath(boltPath, fillPaint)
    }
}
