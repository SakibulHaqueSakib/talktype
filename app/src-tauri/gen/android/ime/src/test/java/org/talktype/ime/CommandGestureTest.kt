package org.talktype.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class CommandGestureTest {
    private val gesture = CommandGesture()

    @Test fun ownerDownAndUpEmitOnePair() {
        assertEquals(CommandEdge.DOWN, gesture.down(8))
        assertNull(gesture.move { true })
        assertEquals(CommandEdge.UP, gesture.up(8, true))
        assertNull(gesture.up(8, true))
    }

    @Test fun secondaryPointerDoesNotTakeOver() {
        assertEquals(CommandEdge.DOWN, gesture.down(7))
        assertNull(gesture.down(12))
        assertNull(gesture.up(12, false))
        assertEquals(CommandEdge.UP, gesture.up(7, true))
        assertNull(gesture.up(12, true))
    }

    @Test fun leavingThePadCancelsEvenIfTheFingerReturns() {
        assertEquals(CommandEdge.DOWN, gesture.down(1))
        assertEquals(CommandEdge.CANCEL, gesture.move { false })
        assertNull(gesture.move { true })
        assertNull(gesture.up(1, true))
    }

    @Test fun releasingOutsideAlsoCancels() {
        assertEquals(CommandEdge.DOWN, gesture.down(1))
        assertEquals(CommandEdge.CANCEL, gesture.up(1, false))
    }

    @Test fun aSystemCancelNeverRunsTheCommand() {
        assertEquals(CommandEdge.DOWN, gesture.down(1))
        assertEquals(CommandEdge.CANCEL, gesture.cancel())
        assertNull(gesture.cancel())
        assertNull(gesture.up(1, true))
    }

    @Test fun accessibilityStartsAndFinishesWithoutTouchEvents() {
        assertEquals(CommandEdge.DOWN, gesture.accessibilityAction())
        assertNull(gesture.down(1))
        assertNull(gesture.up(1, true))
        assertEquals(CommandEdge.UP, gesture.accessibilityAction())
    }

    @Test fun accessibilityCannotEndATouchHold() {
        assertEquals(CommandEdge.DOWN, gesture.down(1))
        assertNull(gesture.accessibilityAction())
        assertEquals(CommandEdge.UP, gesture.up(1, true))
    }
}
