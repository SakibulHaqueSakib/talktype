package org.talktype.ime

enum class CommandEdge { DOWN, UP, CANCEL }

/** One pointer owns the hold. Accessibility keeps its hold until a second action. */
internal class CommandGesture {
    private var pointer: Int? = null
    var accessibilityActive = false
        private set

    val active: Boolean get() = pointer != null || accessibilityActive

    fun down(id: Int): CommandEdge? {
        if (active) return null
        pointer = id
        return CommandEdge.DOWN
    }

    fun move(ownerInside: (Int) -> Boolean): CommandEdge? {
        val id = pointer ?: return null
        return if (ownerInside(id)) null else cancel()
    }

    fun up(id: Int, inside: Boolean): CommandEdge? {
        if (pointer != id) return null
        pointer = null
        return if (inside) CommandEdge.UP else CommandEdge.CANCEL
    }

    fun cancel(): CommandEdge? {
        if (!active) return null
        pointer = null
        accessibilityActive = false
        return CommandEdge.CANCEL
    }

    fun accessibilityAction(): CommandEdge? {
        if (pointer != null) return null
        accessibilityActive = !accessibilityActive
        return if (accessibilityActive) CommandEdge.DOWN else CommandEdge.UP
    }
}
