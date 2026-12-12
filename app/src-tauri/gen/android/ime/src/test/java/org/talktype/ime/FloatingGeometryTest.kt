package org.talktype.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FloatingGeometryTest {
    private val phonePortrait = SafeBounds(left = 0, top = 84, right = 1080, bottom = 2268)
    private val phoneLandscape = SafeBounds(left = 84, top = 64, right = 2268, bottom = 1016)
    private val bubble = 147 // 56 dp at 2.625 density
    private val margin = 21  // 8 dp
    private val gap = 21     // 8 dp

    @Test
    fun modeRulesAlwaysDockPasswordPhoneAndTypingLayers() {
        // Default unpinned voice floats
        assertTrue(FloatingGeometry.shouldFloat(dockedPref = false, secure = false, layer = Layer.VOICE))
        // Pinned voice docks
        assertFalse(FloatingGeometry.shouldFloat(dockedPref = true, secure = false, layer = Layer.VOICE))
        // Password field always docks even when unpinned
        assertFalse(FloatingGeometry.shouldFloat(dockedPref = false, secure = true, layer = Layer.VOICE))
        assertFalse(FloatingGeometry.shouldFloat(dockedPref = false, secure = true, layer = Layer.QWERTY))
        // Phone / number pad always docks
        assertFalse(FloatingGeometry.shouldFloat(dockedPref = false, secure = false, layer = Layer.PHONE))
        // Typing / symbols layers always dock
        assertFalse(FloatingGeometry.shouldFloat(dockedPref = false, secure = false, layer = Layer.QWERTY))
        assertFalse(FloatingGeometry.shouldFloat(dockedPref = false, secure = false, layer = Layer.SYMBOLS))
    }

    @Test
    fun clampBubbleKeepsClearOfSystemBars() {
        val topLeft = FloatingGeometry.clampBubble(-200, 0, bubble, phonePortrait, margin)
        assertEquals(phonePortrait.left + margin, topLeft.x)
        assertEquals(phonePortrait.top + margin, topLeft.y)

        val bottomRight = FloatingGeometry.clampBubble(2000, 3000, bubble, phonePortrait, margin)
        assertEquals(phonePortrait.right - margin - bubble, bottomRight.x)
        assertEquals(phonePortrait.bottom - margin - bubble, bottomRight.y)
    }

    @Test
    fun snapToEdgeChoosesNearestSideAndRoundTrips() {
        // Left half -> snaps to left edge
        val (leftPt, leftPos) = FloatingGeometry.snapToEdge(200, 600, bubble, phonePortrait, margin)
        assertEquals(EdgeSide.LEFT, leftPos.side)
        assertEquals(phonePortrait.left + margin, leftPt.x)
        assertEquals(600, leftPt.y)

        val restoredLeft = FloatingGeometry.positionFromSaved(leftPos, bubble, phonePortrait, margin)
        assertEquals(leftPt, restoredLeft)

        // Right half -> snaps to right edge
        val (rightPt, rightPos) = FloatingGeometry.snapToEdge(700, 1500, bubble, phonePortrait, margin)
        assertEquals(EdgeSide.RIGHT, rightPos.side)
        assertEquals(phonePortrait.right - margin - bubble, rightPt.x)
        assertEquals(1500, rightPt.y)

        val restoredRight = FloatingGeometry.positionFromSaved(rightPos, bubble, phonePortrait, margin)
        assertEquals(rightPt, restoredRight)
    }

    @Test
    fun orientationSafeBoundsKeepLandscapeBubbleClearOfCutoutsAndBars() {
        val pos = BubblePos(EdgeSide.LEFT, 0.5f)
        val pt = FloatingGeometry.positionFromSaved(pos, bubble, phoneLandscape, margin)
        assertEquals(phoneLandscape.left + margin, pt.x)
        assertTrue(pt.y >= phoneLandscape.top + margin)
        assertTrue(pt.y + bubble <= phoneLandscape.bottom - margin)
    }

    @Test
    fun placeCardSitsBesideBubbleOnPhoneAndStaysInSafeBounds() {
        val cardW = 766 // ~292 dp
        val cardH = 480 // ~183 dp

        // Bubble on right near bottom -> card placed to its left and clamped above nav bar
        val rightBubble = RectI(
            left = phonePortrait.right - margin - bubble,
            top = phonePortrait.bottom - margin - bubble,
            right = phonePortrait.right - margin,
            bottom = phonePortrait.bottom - margin,
        )
        val leftCard = FloatingGeometry.placeCard(rightBubble, cardW, cardH, phonePortrait, margin, gap)
        assertEquals(rightBubble.left - gap - cardW, leftCard.x)
        assertEquals(phonePortrait.bottom - margin - cardH, leftCard.y)
        assertTrue(leftCard.x >= phonePortrait.left + margin)

        // Bubble on left near top -> card placed to its right and clamped below status bar
        val leftBubble = RectI(
            left = phonePortrait.left + margin,
            top = phonePortrait.top + margin,
            right = phonePortrait.left + margin + bubble,
            bottom = phonePortrait.top + margin + bubble,
        )
        val rightCard = FloatingGeometry.placeCard(leftBubble, cardW, cardH, phonePortrait, margin, gap)
        assertEquals(leftBubble.right + gap, rightCard.x)
        assertEquals(phonePortrait.top + margin, rightCard.y)
        assertTrue(rightCard.x + cardW <= phonePortrait.right - margin)
    }

    @Test
    fun placeCardFallsBackAboveOrBelowOnUltraNarrowScreen() {
        val narrow = SafeBounds(left = 0, top = 48, right = 640, bottom = 1200)
        val bSize = 112
        val cardW = 540
        val cardH = 360

        val bottomBubble = RectI(narrow.right - 16 - bSize, 900, narrow.right - 16, 900 + bSize)
        val above = FloatingGeometry.placeCard(bottomBubble, cardW, cardH, narrow, 16, 16)
        assertEquals(bottomBubble.top - 16 - cardH, above.y)
        assertTrue(above.x >= narrow.left + 16)
        assertTrue(above.x + cardW <= narrow.right - 16)

        val topBubble = RectI(narrow.left + 16, 80, narrow.left + 16 + bSize, 80 + bSize)
        val below = FloatingGeometry.placeCard(topBubble, cardW, cardH, narrow, 16, 16)
        assertEquals(topBubble.bottom + 16, below.y)
    }

    @Test
    fun placePillSitsOnInwardSideOfBubble() {
        val pillW = 420
        val pillH = 96
        val rightBubble = RectI(912, 1200, 912 + bubble, 1200 + bubble)
        val pillLeft = FloatingGeometry.placePill(rightBubble, pillW, pillH, phonePortrait, margin, gap)
        assertEquals(rightBubble.left - gap - pillW, pillLeft.x)
        assertEquals(rightBubble.centerY - pillH / 2, pillLeft.y)

        val leftBubble = RectI(margin, 1200, margin + bubble, 1200 + bubble)
        val pillRight = FloatingGeometry.placePill(leftBubble, pillW, pillH, phonePortrait, margin, gap)
        assertEquals(leftBubble.right + gap, pillRight.x)
    }

    @Test
    fun vuSegmentsRespectReducedMotionTwoStateFallback() {
        assertEquals(0, FloatingGeometry.activeVuSegments(0.0f, reducedMotion = false))
        assertEquals(0, FloatingGeometry.activeVuSegments(0.01f, reducedMotion = false))
        assertEquals(1, FloatingGeometry.activeVuSegments(0.05f, reducedMotion = false))
        assertEquals(5, FloatingGeometry.activeVuSegments(0.5f, reducedMotion = false))
        assertEquals(9, FloatingGeometry.activeVuSegments(1.0f, reducedMotion = false))

        // Reduced motion: 0 when quiet, all 9 when speech detected (> 0.08)
        assertEquals(0, FloatingGeometry.activeVuSegments(0.05f, reducedMotion = true))
        assertEquals(9, FloatingGeometry.activeVuSegments(0.2f, reducedMotion = true))
    }
}
