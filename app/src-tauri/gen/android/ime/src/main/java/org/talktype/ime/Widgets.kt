package org.talktype.ime

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.LayerDrawable
import android.graphics.drawable.StateListDrawable
import android.view.Gravity
import android.view.View
import android.widget.TextView

fun Context.dp(v: Float): Int = (v * resources.displayMetrics.density + 0.5f).toInt()
fun Context.dpf(v: Float): Float = v * resources.displayMetrics.density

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
class VuMeter(ctx: Context, private val on: Int, private val off: Int) : View(ctx) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val r = RectF()
    var level = 0f // 0..1
        set(v) { field = v.coerceIn(0f, 1f); invalidate() }
    var lit = true

    override fun onDraw(c: Canvas) {
        val n = 9
        val gap = context.dpf(2f)
        val bw = (width - gap * (n - 1)) / n
        for (i in 0 until n) {
            val h = height * (0.35f + 0.65f * (i + 1) / n)
            val active = lit && level * n > i
            paint.color = if (active) on else off
            r.set(i * (bw + gap), height - h, i * (bw + gap) + bw, height.toFloat())
            c.drawRoundRect(r, context.dpf(1f), context.dpf(1f), paint)
        }
    }
}

/** Microphone glyph in Phosphor's geometry (rounded capsule, cradle arc, stem). */
class MicGlyph(ctx: Context, var color: Int, private val filled: Boolean) : View(ctx) {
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
