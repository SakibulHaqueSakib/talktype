package org.talktype.ime

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.LayerDrawable
import android.graphics.drawable.StateListDrawable
import android.os.Build
import android.provider.Settings
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.ForegroundColorSpan
import android.text.style.UnderlineSpan
import android.view.Gravity
import android.view.View
import android.widget.TextView

fun Context.dp(v: Float): Int = (v * resources.displayMetrics.density + 0.5f).toInt()
fun Context.dpf(v: Float): Float = v * resources.displayMetrics.density

/** True when the user turned animations off (Accessibility → Remove animations / animator scale = 0). */
fun Context.isReducedMotion(): Boolean {
    if (Build.VERSION.SDK_INT >= 26 && !ValueAnimator.areAnimatorsEnabled()) return true
    val scale = runCatching {
        Settings.Global.getFloat(contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
    }.getOrDefault(1f)
    return scale == 0f
}

/** Colour + border width for the current theme (tokens.json). High-contrast themes use heavier borders. */
class Look(val name: String, val p: Palette) {
    val hc = name.startsWith("hc")
    val border get() = if (hc) 2f else 1f
    val borderState get() = if (hc) 2f else 1.5f
    val borderCommand get() = if (hc) 3f else 2f
}

/** Rounded keycap: fill, outline and a bottom bevel (`color.bevel.keycap`), darker fill while pressed. */
fun keycap(ctx: Context, look: Look, fill: Int, outline: Int, outlineDp: Float, pressed: Int = look.p.bgActive): StateListDrawable {
    fun shape(f: Int) = LayerDrawable(arrayOf(
        GradientDrawable().apply { setColor(look.p.bevelKeycap); cornerRadius = ctx.dpf(Tokens.RADIUS_MD) },
        GradientDrawable().apply {
            setColor(f); cornerRadius = ctx.dpf(Tokens.RADIUS_MD)
            setStroke(maxOf(1, ctx.dpf(outlineDp).toInt()), outline)
        },
    )).apply { setLayerInset(1, 0, 0, 0, if (look.hc) 0 else ctx.dp(2f)) }
    return StateListDrawable().apply {
        addState(intArrayOf(android.R.attr.state_pressed), shape(pressed))
        addState(intArrayOf(), shape(fill))
    }
}

/** A text key. `tag` content description is the accessible name. */
fun keyView(ctx: Context, look: Look, label: String, desc: String? = null, sp: Float = Tokens.TYPE_BODY_SP, strong: Boolean = false,
            fill: Int = look.p.bgSurface, textColor: Int = look.p.textPrimary, outline: Int = look.p.borderControl, outlineDp: Float = look.border): TextView =
    TextView(ctx).apply {
        text = label
        contentDescription = desc ?: label
        textSize = sp
        setTextColor(textColor)
        gravity = Gravity.CENTER
        typeface = if (strong) android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL) else android.graphics.Typeface.DEFAULT
        background = keycap(ctx, look, fill, outline, outlineDp)
        isClickable = true
        isFocusable = false // IMEs must not steal focus
        minimumHeight = ctx.dp(Tokens.TOUCH_MIN.toFloat())
        minHeight = ctx.dp(Tokens.TOUCH_MIN.toFloat())
        includeFontPadding = false
        setPadding(0, 0, 0, ctx.dp(2f))
    }

/** Nine segmented VU bars (plan-ui §3.3, §4.1). Redrawn at the capture cadence; no animation in between. */
class VuMeter(ctx: Context, var on: Int, var off: Int) : View(ctx) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val r = RectF()
    var level = 0f // 0..1
        set(v) { field = v.coerceIn(0f, 1f); invalidate() }
    var lit = true

    override fun onDraw(c: Canvas) {
        val n = 9
        val gap = context.dpf(2f)
        val bw = (width - gap * (n - 1)) / n
        val litCount = if (lit) FloatingGeometry.activeVuSegments(level, context.isReducedMotion(), n) else 0
        for (i in 0 until n) {
            val h = height * (0.35f + 0.65f * (i + 1) / n)
            val active = i < litCount
            paint.color = if (active) on else off
            r.set(i * (bw + gap), height - h, i * (bw + gap) + bw, height.toFloat())
            c.drawRoundRect(r, context.dpf(1f), context.dpf(1f), paint)
        }
    }
}

/** Microphone glyph in Phosphor's geometry (rounded capsule, cradle arc, stem). */
class MicGlyph(ctx: Context, var color: Int, var filled: Boolean) : View(ctx) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val r = RectF()

    override fun onDraw(c: Canvas) {
        val w = width.toFloat(); val h = height.toFloat()
        val s = context.dpf(1.6f)
        paint.color = color
        paint.strokeWidth = s
        paint.style = if (filled) Paint.Style.FILL else Paint.Style.STROKE
        r.set(w * 0.34f, h * 0.06f, w * 0.66f, h * 0.60f)
        c.drawRoundRect(r, w * 0.16f, w * 0.16f, paint)
        paint.style = Paint.Style.STROKE
        r.set(w * 0.2f, h * 0.22f, w * 0.8f, h * 0.78f)
        c.drawArc(r, 0f, 180f, false, paint)
        c.drawLine(w * 0.5f, h * 0.78f, w * 0.5f, h * 0.94f, paint)
        c.drawLine(w * 0.34f, h * 0.94f, w * 0.66f, h * 0.94f, paint)
    }
}

/** Gear (Phosphor "gear" geometry, simplified): eight teeth around a ring with a hole. */
class GearGlyph(ctx: Context, var color: Int) : View(ctx) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)

    override fun onDraw(c: Canvas) {
        val cx = width / 2f; val cy = height / 2f; val r = minOf(width, height) / 2f
        paint.color = color
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = context.dpf(1.8f)
        paint.strokeCap = Paint.Cap.ROUND
        c.drawCircle(cx, cy, r * 0.62f, paint)
        c.drawCircle(cx, cy, r * 0.24f, paint)
        for (i in 0 until 8) {
            val a = Math.toRadians(i * 45.0)
            val (dx, dy) = Pair(Math.cos(a).toFloat(), Math.sin(a).toFloat())
            c.drawLine(cx + dx * r * 0.62f, cy + dy * r * 0.62f, cx + dx * r * 0.92f, cy + dy * r * 0.92f, paint)
        }
    }
}

/** Push-pin glyph (Phosphor "push-pin-simple" geometry); draws a diagonal slash when [unpin] is true. */
class PinGlyph(ctx: Context, var color: Int, private val unpin: Boolean = false) : View(ctx) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val path = Path()

    override fun onDraw(c: Canvas) {
        val w = width.toFloat(); val h = height.toFloat()
        paint.color = color
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = context.dpf(1.8f)
        paint.strokeCap = Paint.Cap.ROUND
        paint.strokeJoin = Paint.Join.ROUND
        // Pin head bar, tapered body, shoulder bar, needle point.
        c.drawLine(w * 0.28f, h * 0.14f, w * 0.72f, h * 0.14f, paint)
        path.reset()
        path.moveTo(w * 0.34f, h * 0.14f)
        path.lineTo(w * 0.24f, h * 0.56f)
        path.lineTo(w * 0.76f, h * 0.56f)
        path.lineTo(w * 0.66f, h * 0.14f)
        c.drawPath(path, paint)
        c.drawLine(w * 0.18f, h * 0.56f, w * 0.82f, h * 0.56f, paint)
        c.drawLine(w * 0.50f, h * 0.56f, w * 0.50f, h * 0.90f, paint)
        if (unpin) {
            c.drawLine(w * 0.16f, h * 0.84f, w * 0.84f, h * 0.16f, paint)
        }
    }
}

/** Format preview text (tail cut at a word boundary, tentative text underlined) shared by docked & floating views. */
fun formatPreviewText(
    look: Look,
    committed: String,
    tentative: String,
    micState: MicState,
    langChip: String,
    maxChars: Int = 100,
): SpannableStringBuilder {
    val p = look.p
    val sb = SpannableStringBuilder()
    if (committed.isEmpty() && tentative.isEmpty()) {
        val hint = when (micState) {
            MicState.NEEDS_PERMISSION -> "Microphone permission needed"
            MicState.LISTENING -> "Listening…"
            MicState.COMMAND -> "Command…"
            MicState.LOADING -> "Loading…"
            else -> "Tap to Speak · $langChip"
        }
        sb.append(hint)
        sb.setSpan(ForegroundColorSpan(p.textSecondary), 0, sb.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    } else {
        fun tail(x: String) = if (x.length <= maxChars) x else "…" + x.takeLast(maxChars).substringAfter(' ', x.takeLast(maxChars))
        val c = tail(committed)
        val t = tail(tentative)
        sb.append(c)
        sb.setSpan(ForegroundColorSpan(p.textPrimary), 0, sb.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        if (t.isNotEmpty()) {
            val s = sb.length
            sb.append(t)
            sb.setSpan(ForegroundColorSpan(p.textTentative), s, sb.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            sb.setSpan(UnderlineSpan(), s, sb.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
    }
    return sb
}
