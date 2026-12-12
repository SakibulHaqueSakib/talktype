package org.talktype.ime

import kotlin.math.ceil

enum class EdgeSide { LEFT, RIGHT }

data class SafeBounds(val left: Int, val top: Int, val right: Int, val bottom: Int) {
    val width: Int get() = (right - left).coerceAtLeast(0)
    val height: Int get() = (bottom - top).coerceAtLeast(0)
    val midX: Int get() = (left + right) / 2
}

data class BubblePos(val side: EdgeSide = EdgeSide.RIGHT, val yFrac: Float = DEFAULT_Y_FRAC) {
    companion object {
        const val DEFAULT_Y_FRAC = 0.78f
    }
}

data class PointI(val x: Int, val y: Int)

data class RectI(val left: Int, val top: Int, val right: Int, val bottom: Int) {
    val width: Int get() = (right - left).coerceAtLeast(0)
    val height: Int get() = (bottom - top).coerceAtLeast(0)
    val centerX: Int get() = (left + right) / 2
    val centerY: Int get() = (top + bottom) / 2
}

/**
 * Pure geometry and mode rules for the floating IME bubble, tentative text pill, and expanded control card.
 * Kept free of Android framework types so it can be verified directly by JVM unit tests.
 */
object FloatingGeometry {
    /** Password, phone/number, and typing layers always dock; only the voice layer floats when unpinned. */
    fun shouldFloat(dockedPref: Boolean, secure: Boolean, layer: Layer): Boolean =
        !dockedPref && !secure && layer == Layer.VOICE

    /** Clamp the bubble's top-left corner inside the safe area (clear of system bars + margin). */
    fun clampBubble(x: Int, y: Int, bubbleSize: Int, safe: SafeBounds, margin: Int): PointI {
        val minX = safe.left + margin
        val maxX = maxOf(minX, safe.right - margin - bubbleSize)
        val minY = safe.top + margin
        val maxY = maxOf(minY, safe.bottom - margin - bubbleSize)
        return PointI(x.coerceIn(minX, maxX), y.coerceIn(minY, maxY))
    }

    /** Snap the bubble to the nearest horizontal edge and return both pixel coordinates and persisted position. */
    fun snapToEdge(x: Int, y: Int, bubbleSize: Int, safe: SafeBounds, margin: Int): Pair<PointI, BubblePos> {
        val clamped = clampBubble(x, y, bubbleSize, safe, margin)
        val minX = safe.left + margin
        val maxX = maxOf(minX, safe.right - margin - bubbleSize)
        val minY = safe.top + margin
        val maxY = maxOf(minY, safe.bottom - margin - bubbleSize)
        val side = if (clamped.x + bubbleSize / 2 < safe.midX) EdgeSide.LEFT else EdgeSide.RIGHT
        val snappedX = if (side == EdgeSide.LEFT) minX else maxX
        val yFrac = if (maxY > minY) {
            ((clamped.y - minY).toFloat() / (maxY - minY).toFloat()).coerceIn(0f, 1f)
        } else {
            BubblePos.DEFAULT_Y_FRAC
        }
        return PointI(snappedX, clamped.y) to BubblePos(side, yFrac)
    }

    /** Restore a persisted edge-snapped position into pixel coordinates for the current safe bounds. */
    fun positionFromSaved(pos: BubblePos, bubbleSize: Int, safe: SafeBounds, margin: Int): PointI {
        val minX = safe.left + margin
        val maxX = maxOf(minX, safe.right - margin - bubbleSize)
        val minY = safe.top + margin
        val maxY = maxOf(minY, safe.bottom - margin - bubbleSize)
        val x = if (pos.side == EdgeSide.LEFT) minX else maxX
        val y = minY + ((maxY - minY) * pos.yFrac.coerceIn(0f, 1f) + 0.5f).toInt()
        return PointI(x, y.coerceIn(minY, maxY))
    }

    /**
     * Place the expanded control card next to the bubble. Prefers horizontally beside the bubble on its inward
     * side; falls back to above (or below) the bubble on ultra-narrow screens so controls never clip.
     */
    fun placeCard(bubble: RectI, cardW: Int, cardH: Int, safe: SafeBounds, margin: Int, gap: Int): PointI {
        val minX = safe.left + margin
        val maxX = maxOf(minX, safe.right - margin - cardW)
        val minY = safe.top + margin
        val maxY = maxOf(minY, safe.bottom - margin - cardH)

        val onRight = bubble.centerX >= safe.midX
        val sideX = if (onRight) bubble.left - gap - cardW else bubble.right + gap
        val fitsHorizontally = if (onRight) sideX >= minX else sideX + cardW <= safe.right - margin
        if (fitsHorizontally) {
            val centeredY = (bubble.centerY - cardH / 2).coerceIn(minY, maxY)
            return PointI(sideX.coerceIn(minX, maxX), centeredY)
        }

        // Narrow screen fallback: place above the bubble if room permits, else below.
        val alignedX = (if (onRight) bubble.right - cardW else bubble.left).coerceIn(minX, maxX)
        val aboveY = bubble.top - gap - cardH
        val belowY = bubble.bottom + gap
        val y = when {
            aboveY >= minY -> aboveY
            belowY + cardH <= safe.bottom - margin -> belowY
            else -> aboveY.coerceIn(minY, maxY)
        }
        return PointI(alignedX, y)
    }

    /** Place the tentative-text pill on the inward side of the bubble, vertically aligned with it. */
    fun placePill(bubble: RectI, pillW: Int, pillH: Int, safe: SafeBounds, margin: Int, gap: Int): PointI {
        val minX = safe.left + margin
        val maxX = maxOf(minX, safe.right - margin - pillW)
        val minY = safe.top + margin
        val maxY = maxOf(minY, safe.bottom - margin - pillH)
        val onRight = bubble.centerX >= safe.midX
        val rawX = if (onRight) bubble.left - gap - pillW else bubble.right + gap
        val rawY = bubble.centerY - pillH / 2
        return PointI(rawX.coerceIn(minX, maxX), rawY.coerceIn(minY, maxY))
    }

    /**
     * Number of lit VU segments (0..totalSegments). When reduced motion is enabled, simplifies to a 2-state
     * indicator: 0 (quiet) vs all segments lit (speech detected), per plan-ui §3.4.
     */
    fun activeVuSegments(level: Float, reducedMotion: Boolean, totalSegments: Int = 9): Int {
        val clamped = level.coerceIn(0f, 1f)
        if (reducedMotion) return if (clamped > 0.08f) totalSegments else 0
        if (clamped <= 0.02f) return 0
        return ceil(clamped * totalSegments).toInt().coerceIn(1, totalSegments)
    }
}
